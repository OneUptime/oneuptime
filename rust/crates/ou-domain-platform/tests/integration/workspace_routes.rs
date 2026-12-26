//! The Dashboard's workspace routes this server serves, on PostgreSQL: the
//! links behind a record's "Open in ..." buttons, the project's number
//! prefixes for the rule form, who is in a record's channels and adding
//! people to them (against fake Slack, Mattermost and Matrix servers), how
//! far asking the members to connect their accounts got, "Send Test Now" of
//! a workspace summary and "Test Rule" of a notification rule.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send, send_json, user_headers, HttpResponse,
    TestResult,
};
use axum::body::Bytes;
use axum::extract::Path;
use axum::http::{Method, StatusCode};
use axum::routing::{any, post};
use axum::{Json, Router};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::*;
use ou_domain_platform::testing::ensure_project;
use ou_domain_platform::workspace_routes::{
    RECORD_NOT_FOUND, RULE_NUMBER_PREFIXES_PERMISSION_MESSAGE, UNKNOWN_WORKSPACE,
};
use ou_notifications::slack::SlackClient;
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpListener;
use uuid::Uuid;

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `CommonAPI.assertAuthenticatedProjectMember` of someone not of the project.
const NOT_AUTHORIZED_FOR_PROJECT: &str = "You are not authorized to access this project's data.";

/// `WORKSPACE_ASK_TO_CONNECT_PERMISSION_MESSAGE`.
const ASK_TO_CONNECT_REFUSED: &str =
    "Only a Project Owner or Project Admin can ask the project's members to connect their accounts.";

const NO_CACHE: &str = "no-store, no-cache, must-revalidate";

fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

/// The platform over `pool`.
fn pg_state(pool: &PgPool) -> Arc<PlatformDomainState> {
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    Arc::new(PlatformDomainState::with_components(
        config,
        store as Arc<dyn PlatformStore>,
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ))
}

/// The answer's status and JSON body.
fn answer(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    Ok((response.status, response.json()?))
}

fn thrown(status: StatusCode, message: &str) -> (StatusCode, Value) {
    (status, json!({ "error": message }))
}

/// An incident of `project`, in a state and of a severity of its own, its
/// channels `channels`.
pub(crate) async fn insert_incident(
    pool: &PgPool,
    project: Uuid,
    channels: Option<Value>,
) -> TestResult<Uuid> {
    let state_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "isCreatedState", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Created', $3, '#ef4444', 1, true, NOW(), NOW())"#,
    )
    .bind(state_id)
    .bind(project)
    .bind(format!("is-{}", state_id.simple()))
    .execute(pool)
    .await?;
    let severity_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color",
               "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Critical', $3, '#dc2626', 1, NOW(), NOW())"#,
    )
    .bind(severity_id)
    .bind(project)
    .bind(format!("isev-{}", severity_id.simple()))
    .execute(pool)
    .await?;
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
               "currentIncidentStateId", "incidentSeverityId", "postUpdatesToWorkspaceChannels",
               "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Database down', $3, $4, $5, $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("inc-{}", id.simple()))
    .bind(state_id)
    .bind(severity_id)
    .bind(channels)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project's connection to a workspace, made `age_days` ago.
async fn insert_connection(
    pool: &PgPool,
    project: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    misc_data: Value,
    age_days: i32,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "authToken",
               "workspaceType", "workspaceProjectId", "miscData", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'token', $3, $4, $5,
                   NOW() - make_interval(days => $6), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(workspace_type)
    .bind(workspace_project_id)
    .bind(misc_data)
    .bind(age_days)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn a_records_channels_are_linked_on_the_workspace_each_was_made_in() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = common::router(pg_state(&pool));

    let project = Uuid::new_v4();
    let other_project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    ensure_project(&pool, other_project).await?;
    let teams_team = "11111111-2222-3333-4444-555555555555";
    let tenant = "66666666-7777-8888-9999-000000000000";
    let mattermost_team = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
    let other_mattermost_team = "bbbbbbbbbbbbbbbbbbbbbbbbbb";
    let incident = insert_incident(
        &pool,
        project,
        Some(json!([
            {
                "workspaceType": "MicrosoftTeams",
                "id": "19:abc_DEF@thread.tacv2",
                "name": "inc-42",
                "teamId": teams_team
            },
            { "workspaceType": "Slack", "id": "C0456DEF", "name": " inc-42 " },
            "not a channel",
            { "workspaceType": "Slack", "id": "C0456DEF", "name": "the same channel again" },
            { "workspaceType": "Slack", "id": "not a Slack id", "name": "inc-43" },
            {
                "workspaceType": "Mattermost",
                "id": "zzzzzzzzzzzzzzzzzzzzzzzzzz",
                "name": "inc-42",
                "teamId": other_mattermost_team
            },
            { "workspaceType": "Matrix", "id": "!room:example.org", "name": "Incident 42" },
            { "workspaceType": "Discord", "id": "1", "name": "inc-42" }
        ])),
    )
    .await?;
    // The newest Slack connection is the one read; its team is the one it
    // names in its own data.
    insert_connection(&pool, project, "Slack", "TOLD0001", json!({}), 2).await?;
    insert_connection(
        &pool,
        project,
        "Slack",
        "T0123ABC",
        json!({ "teamId": "T0999XYZ" }),
        0,
    )
    .await?;
    insert_connection(&pool, project, "MicrosoftTeams", tenant, json!({}), 0).await?;
    insert_connection(
        &pool,
        project,
        "Mattermost",
        mattermost_team,
        json!({
            "serverUrl": "https://chat.example.com/mm/",
            "teamId": mattermost_team,
            "teamName": "ops",
            "teams": [{ "id": other_mattermost_team, "name": "platform" }]
        }),
        0,
    )
    .await?;
    insert_connection(
        &pool,
        project,
        "Matrix",
        "example.org",
        json!({
            "homeserverUrl": "https://matrix.example.org",
            "webClientUrl": "https://app.element.io/"
        }),
        0,
    )
    .await?;

    let owner = user_headers(leak(Uuid::new_v4().to_string()), leak(project.to_string()));
    let uri = format!("/api/workspace-channel-link/incident/{incident}");
    let links = send(&router, Method::GET, &uri, &owner, None).await?;
    assert_eq!(
        answer(&links)?,
        (
            StatusCode::OK,
            json!({ "links": [
                {
                    "workspaceType": "Slack",
                    "channelName": "inc-42",
                    "url": "https://slack.com/app_redirect?channel=C0456DEF&team=T0999XYZ"
                },
                {
                    "workspaceType": "MicrosoftTeams",
                    "channelName": "inc-42",
                    "url": format!("https://teams.microsoft.com/l/channel/19%3Aabc_DEF%40thread.tacv2/inc-42?groupId={teams_team}&tenantId={tenant}")
                },
                {
                    "workspaceType": "Mattermost",
                    "channelName": "inc-42",
                    "url": "https://chat.example.com/mm/platform/channels/inc-42"
                },
                {
                    "workspaceType": "Matrix",
                    "channelName": "Incident 42",
                    "url": "https://app.element.io/#/room/!room%3Aexample.org"
                }
            ] })
        )
    );
    assert_eq!(links.header("cache-control"), Some(NO_CACHE));
    assert_eq!(links.header("pragma"), Some("no-cache"));

    // A workspace disconnected since gets no link: there is nowhere to go.
    sqlx::query(r#"UPDATE "WorkspaceProjectAuthToken" SET "deletedAt" = NOW() WHERE "projectId" = $1 AND "workspaceType" <> 'MicrosoftTeams'"#)
        .bind(project)
        .execute(&pool)
        .await?;
    let links = send(&router, Method::GET, &uri, &owner, None).await?;
    let urls: Vec<String> = links.json()?["links"]
        .as_array()
        .map(|links| {
            links
                .iter()
                .filter_map(|link| link["workspaceType"].as_str().map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    assert_eq!(urls, vec!["MicrosoftTeams".to_string()]);

    // A record without channels has no links.
    let quiet = insert_incident(&pool, project, None).await?;
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-link/incident/{quiet}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(answer(&response)?, (StatusCode::OK, json!({ "links": [] })));

    // Another project's record, or one that is not there, is not found.
    let elsewhere = insert_incident(
        &pool,
        other_project,
        Some(json!([
            { "workspaceType": "Slack", "id": "C0456DEF", "name": "theirs" }
        ])),
    )
    .await?;
    for id in [elsewhere, Uuid::new_v4()] {
        let response = send(
            &router,
            Method::GET,
            &format!("/api/workspace-channel-link/incident/{id}"),
            &owner,
            None,
        )
        .await?;
        assert_eq!(
            answer(&response)?,
            thrown(StatusCode::NOT_FOUND, RECORD_NOT_FOUND)
        );
    }
    // Nor is an incident looked up as an alert.
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-link/alert/{incident}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::NOT_FOUND, RECORD_NOT_FOUND)
    );

    // The path is read before the record.
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-link/Incident/{incident}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Unknown record type. Use one of: incident, alert, incident-episode, alert-episode, scheduled-maintenance."
        )
    );
    let response = send(
        &router,
        Method::GET,
        "/api/workspace-channel-link/incident/not-an-id",
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::BAD_REQUEST, "The record id is not a valid id.")
    );

    // No one is asked to sign in; a member who may not read incidents is
    // refused the incident.
    let response = send(&router, Method::GET, &uri, &[], None).await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );
    let alerts_only = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(project.to_string()),
        "ReadAlert",
    );
    let response = send(&router, Method::GET, &uri, &alerts_only, None).await?;
    assert_eq!(response.status, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(response.json()?["error"].is_string());
    Ok(())
}

#[tokio::test]
async fn the_channel_members_routes_check_the_caller_the_path_and_the_body_as_node_does(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = common::router(pg_state(&pool));
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let owner = user_headers(leak(Uuid::new_v4().to_string()), leak(project.to_string()));

    // Channels a rule did not make - none, or nothing a channel is made of.
    let quiet = insert_incident(
        &pool,
        project,
        Some(json!([
            "not a channel",
            { "workspaceType": "Slack", "id": "" },
            { "workspaceType": "Discord", "id": "1" }
        ])),
    )
    .await?;
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-members/incident/{quiet}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::OK,
            json!({ "canAddPeople": false, "channels": [] })
        )
    );
    assert_eq!(response.header("cache-control"), Some(NO_CACHE));

    // A record with a channel of a workspace the project is not connected to:
    // said so, and nothing is asked of the workspace.
    let busy = insert_incident(
        &pool,
        project,
        Some(json!([{ "workspaceType": "Slack", "id": "C0456DEF", "name": "inc-42" }])),
    )
    .await?;
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-members/incident/{busy}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::OK,
            json!({ "canAddPeople": true, "channels": [{
                "channelId": "C0456DEF",
                "workspaceType": "Slack",
                "name": "inc-42",
                "isPrivate": null,
                "state": "not-connected",
                "people": [],
                "peopleCount": 0,
                "viewer": "not-found"
            }] })
        )
    );

    // A record the caller cannot see is not found; no one signs in first.
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-members/alert/{busy}"),
        &owner,
        None,
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::NOT_FOUND, RECORD_NOT_FOUND)
    );
    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-members/incident/{busy}"),
        &[],
        None,
    )
    .await?;
    assert_eq!(response.status, StatusCode::UNAUTHORIZED);

    // Adding people: Node's checks of the caller, the path and the body, in
    // Node's order; then the channel, which can take nobody: Slack is not
    // connected.
    let add = format!("/api/workspace-channel-members/incident/{busy}/add");
    let asked = |body: Value| {
        let router = router.clone();
        let owner = owner.clone();
        let add = add.clone();
        async move { answer(&send_json(&router, Method::POST, &add, &owner, &body).await?) }
    };
    assert_eq!(
        asked(json!({ "userIds": [Uuid::new_v4().to_string()] })).await?,
        thrown(StatusCode::BAD_REQUEST, "channelId is required.")
    );
    assert_eq!(
        asked(json!({ "channelId": "C0456DEF", "userIds": "everyone" })).await?,
        thrown(StatusCode::BAD_REQUEST, "userIds must be a list of ids.")
    );
    let too_many_teams: Vec<String> = (0..11).map(|_| Uuid::new_v4().to_string()).collect();
    assert_eq!(
        asked(json!({ "channelId": "C0456DEF", "teamIds": too_many_teams })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "teamIds may name at most 10 at a time."
        )
    );
    assert_eq!(
        asked(json!({ "channelId": "C0456DEF", "userIds": [] })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Name at least one person or team to add."
        )
    );
    assert_eq!(
        asked(json!({ "channelId": "C0456DEF", "userIds": [Uuid::new_v4().to_string()] })).await?,
        (
            StatusCode::OK,
            json!({ "channelState": "not-connected", "results": [] })
        )
    );
    let elsewhere = format!(
        "/api/workspace-channel-members/incident/{}/add",
        Uuid::new_v4()
    );
    let response = send_json(
        &router,
        Method::POST,
        &elsewhere,
        &owner,
        &json!({ "channelId": "C0456DEF", "userIds": [Uuid::new_v4().to_string()] }),
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::NOT_FOUND, RECORD_NOT_FOUND)
    );
    // An API key is no member.
    let key = api_key_headers(leak(project.to_string()));
    let response = send_json(
        &router,
        Method::POST,
        &add,
        &key,
        &json!({ "channelId": "C0456DEF", "userIds": [Uuid::new_v4().to_string()] }),
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
    );
    let channels: Option<Value> = sqlx::query_scalar(
        r#"SELECT "postUpdatesToWorkspaceChannels" FROM "Incident" WHERE "_id" = $1"#,
    )
    .bind(busy)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        channels,
        Some(json!([{ "workspaceType": "Slack", "id": "C0456DEF", "name": "inc-42" }]))
    );
    Ok(())
}

#[tokio::test]
async fn the_rule_form_reads_the_projects_number_prefixes() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let router = common::router(pg_state(&pool));
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    sqlx::query(
        r#"UPDATE "Project" SET "incidentNumberPrefix" = 'INC-', "alertNumberPrefix" = '',
               "scheduledMaintenanceNumberPrefix" = 'SM-' WHERE "_id" = $1"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;
    let uri = "/api/workspace-notification-rule/number-prefixes";

    let owner = user_headers(leak(Uuid::new_v4().to_string()), leak(project.to_string()));
    let response = send(&router, Method::GET, uri, &owner, None).await?;
    assert_eq!(
        answer(&response)?,
        (
            StatusCode::OK,
            json!({ "numberPrefixes": {
                "Incident": "INC-",
                "Alert": null,
                "Incident Episode": null,
                "Alert Episode": null,
                "Scheduled Maintenance": "SM-"
            } })
        )
    );
    assert_eq!(response.header("cache-control"), Some(NO_CACHE));

    // A Settings Member may edit rules without reading the project.
    let rule_reader = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(project.to_string()),
        "ReadWorkspaceNotificationRule",
    );
    let response = send(&router, Method::GET, uri, &rule_reader, None).await?;
    assert_eq!(response.status, StatusCode::OK);
    assert_eq!(
        response.json()?["numberPrefixes"]["Incident"],
        json!("INC-")
    );

    let incidents_only = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(project.to_string()),
        "ReadIncident",
    );
    let response = send(&router, Method::GET, uri, &incidents_only, None).await?;
    assert_eq!(
        answer(&response)?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            RULE_NUMBER_PREFIXES_PERMISSION_MESSAGE
        )
    );
    for headers in [
        api_key_headers(leak(project.to_string())),
        outsider_headers(leak(Uuid::new_v4().to_string()), leak(project.to_string())),
    ] {
        let response = send(&router, Method::GET, uri, &headers, None).await?;
        assert_eq!(
            answer(&response)?,
            thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
        );
    }

    // A project that is not there.
    let gone = user_headers(
        leak(Uuid::new_v4().to_string()),
        leak(Uuid::new_v4().to_string()),
    );
    let response = send(&router, Method::GET, uri, &gone, None).await?;
    assert_eq!(
        answer(&response)?,
        thrown(StatusCode::BAD_REQUEST, "Project not found")
    );
    Ok(())
}

/// `POST /workspace-ask-to-connect/:workspaceType`: a project not connected
/// to the workspace is told so; one whose members are all connected is done
/// at once, and the run is kept for the page under Node's key; while another
/// server asks, a second ask is refused and that server's lock is left alone.
#[tokio::test]
async fn asking_members_to_connect_starts_a_run_or_says_why_not() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = pg_state(&pool);
    let router = common::router(Arc::clone(&state));
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let owner_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified",
               "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Ada Lovelace', $3, true, NOW(), NOW())"#,
    )
    .bind(owner_id)
    .bind(format!("{}@example.com", owner_id.simple()))
    .bind(format!("u-{}", owner_id.simple()))
    .execute(&pool)
    .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, 'Team', $3, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("t-{}", team.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(owner_id)
    .execute(&pool)
    .await?;
    let owner = user_headers(leak(owner_id.to_string()), leak(project.to_string()));
    let start = |workspace_type: &'static str| {
        let router = router.clone();
        let owner = owner.clone();
        async move {
            let response = send(
                &router,
                Method::POST,
                &format!("/api/workspace-ask-to-connect/{workspace_type}"),
                &owner,
                None,
            )
            .await?;
            answer(&response)
        }
    };

    assert_eq!(
        start("Slack").await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "Slack is not connected to this project. Connect it first."
        )
    );

    sqlx::query(
        r#"INSERT INTO "WorkspaceProjectAuthToken" ("_id", "version", "projectId", "authToken",
               "workspaceType", "workspaceProjectId", "miscData", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'xoxb-token', 'Slack', 'T0123', '{}', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "authToken", "workspaceUserId", "workspaceType", "miscData", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, $3, 'token', 'U1', 'Slack', '{}', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(owner_id)
    .execute(&pool)
    .await?;

    // Everybody is connected: nobody to ask, done at once.
    let (status, done) = start("Slack").await?;
    assert_eq!(status, StatusCode::OK, "{done}");
    assert_eq!(done["memberCount"], json!(1));
    assert_eq!(done["connectedCount"], json!(1));
    assert_eq!(done["run"]["state"], json!("done"));
    assert_eq!(done["run"]["toAskCount"], json!(0));
    assert_eq!(done["run"]["askedByName"], json!("Ada Lovelace"));
    let key = format!("{}:Slack", project.to_string().to_lowercase());
    let kept = state
        .workspace_cache
        .get(&format!("workspace-ask-to-connect-run-{key}"))
        .await?
        .ok_or("the run is kept")?;
    assert_eq!(serde_json::from_str::<Value>(&kept)?, done["run"]);
    let lock = format!("workspace-ask-to-connect-lock-{key}");
    assert_eq!(state.workspace_cache.get(&lock).await?, None);

    // Another server is asking.
    state
        .workspace_cache
        .set(&lock, "a-server".to_string(), Duration::from_secs(60))
        .await?;
    assert_eq!(
        start("Slack").await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "OneUptime is already asking this project's members to connect their accounts. Wait for it to finish."
        )
    );
    assert_eq!(
        state.workspace_cache.get(&lock).await?.as_deref(),
        Some("a-server")
    );
    Ok(())
}

/// `POST /workspace-notification-summary/test/:id` ("Send Test Now"): the
/// summary is posted at once, and the answer is empty; a test a channel did
/// not get is a 400 whose `channels` the Dashboard lists; a summary of
/// another project is nobody's to test.
#[tokio::test]
async fn a_test_of_a_summary_is_posted_or_says_what_became_of_it_in_each_channel() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack = format!("http://{}/api", listener.local_addr()?);
    let posted = Arc::new(parking_lot::Mutex::new(Vec::<Value>::new()));
    let calls = Arc::clone(&posted);
    let fake = Router::new().route(
        "/api/{method}",
        post(move |Path(method): Path<String>, body: Bytes| async move {
            Json(match method.as_str() {
                "conversations.list" => json!({
                    "ok": true, "channels": [{ "id": "C1", "name": "ops" }]
                }),
                "conversations.members" => json!({ "ok": true, "members": ["U_BOT"] }),
                "chat.postMessage" => {
                    let message: Value = serde_json::from_slice(&body).unwrap_or_default();
                    calls.lock().push(message);
                    json!({ "ok": true, "ts": "1.1", "channel": "C1" })
                }
                _ => json!({ "ok": false, "error": "unknown_method" }),
            })
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, fake).await;
    });
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = Arc::new(
        PlatformDomainState::with_components(
            PlatformConfig::default(),
            Arc::new(PgPlatformStore::new(
                pool.clone(),
                &PlatformConfig::default(),
            )),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(Arc::clone(&service))
        .with_workspace_bot_posts(
            WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
                .with_slack_client(SlackClient::new(slack, false)),
        ),
    );
    let router = common::router(state);
    let (project, other) = (Uuid::new_v4(), Uuid::new_v4());
    ensure_project(&pool, project).await?;
    ensure_project(&pool, other).await?;
    let mut connection = Map::new();
    connection.insert("projectId".into(), json!(project.to_string()));
    connection.insert("workspaceType".into(), json!("Slack"));
    connection.insert("workspaceProjectId".into(), json!("T1"));
    connection.insert("authToken".into(), json!("xoxb-1"));
    connection.insert("miscData".into(), json!({ "botUserId": "U_BOT" }));
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("the schema has the table")?,
            connection,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let insert = |project: Uuid, channels: Value| {
        let pool = pool.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "WorkspaceNotificationSummary" ("_id", "projectId", "name", "workspaceType",
                       "summaryType", "recurringInterval", "numberOfDaysOfData", "channelNames", "summaryItems",
                       "isEnabled", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, 'Weekly', 'Slack', 'Alert', '{}', 7, $3, '["Total Count"]', TRUE, NOW(), NOW(), 1)"#,
            )
            .bind(id)
            .bind(project)
            .bind(channels)
            .execute(&pool)
            .await?;
            Ok::<Uuid, sqlx::Error>(id)
        }
    };
    let owner = user_headers(leak(Uuid::new_v4().to_string()), leak(project.to_string()));
    let test = |id: Uuid| {
        let (router, owner) = (router.clone(), owner.clone());
        async move {
            let response = send(
                &router,
                Method::POST,
                &format!("/api/workspace-notification-summary/test/{id}"),
                &owner,
                None,
            )
            .await?;
            answer(&response)
        }
    };

    let sent = insert(project, json!(["#ops"])).await?;
    assert_eq!(test(sent).await?, (StatusCode::OK, json!({})));
    assert_eq!(posted.lock().len(), 1);
    assert!(posted.lock()[0]
        .to_string()
        .contains("*Total:* 0 alerts  ·  *Open:* 0  ·  *Resolved:* 0"));

    let half = insert(project, json!(["ops", "missing"])).await?;
    let missing = "The Slack channel #missing was not found. If it is a private channel, invite OneUptime's bot to it in Slack.";
    assert_eq!(
        test(half).await?,
        (
            StatusCode::BAD_REQUEST,
            json!({
                "message": format!("The test summary was not posted in 1 of its 2 channels. missing: {missing}"),
                "channels": [
                    { "channelName": "ops", "isPosted": true },
                    { "channelName": "missing", "isPosted": false, "reason": missing }
                ]
            })
        )
    );
    assert_eq!(
        test(insert(project, json!([])).await?).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "The summary has no channel to post in."
        )
    );
    for not_theirs in [insert(other, json!(["ops"])).await?, Uuid::new_v4()] {
        assert_eq!(
            test(not_theirs).await?,
            thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
        );
    }
    assert_eq!(posted.lock().len(), 2, "nothing more was posted");
    Ok(())
}

#[tokio::test]
async fn asking_members_to_connect_shows_who_has_and_how_the_last_ask_went() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = pg_state(&pool);
    let router = common::router(Arc::clone(&state));
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;

    let [connected, unconnected, invited, removed, outsider] = [(); 5].map(|_| Uuid::new_v4());
    for user in [connected, unconnected, invited, removed, outsider] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified",
                   "createdAt", "updatedAt") VALUES ($1, 1, $2, $3, true, NOW(), NOW())"#,
        )
        .bind(user)
        .bind(format!("{}@example.com", user.simple()))
        .bind(format!("u-{}", user.simple()))
        .execute(&pool)
        .await?;
    }
    let [ops, platform] = [(); 2].map(|_| Uuid::new_v4());
    for team in [ops, platform] {
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt",
                   "updatedAt") VALUES ($1, 1, $2, 'Team', $3, NOW(), NOW())"#,
        )
        .bind(team)
        .bind(project)
        .bind(format!("t-{}", team.simple()))
        .execute(&pool)
        .await?;
    }
    // Two members (one in both teams), one who has not accepted, and one
    // removed.
    for (team, user, accepted, deleted) in [
        (ops, connected, true, false),
        (platform, connected, true, false),
        (ops, unconnected, true, false),
        (ops, invited, false, false),
        (platform, removed, true, true),
    ] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation", "deletedAt", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, CASE WHEN $6 THEN NOW() END, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(user)
        .bind(accepted)
        .bind(deleted)
        .execute(&pool)
        .await?;
    }
    // A member connected to Slack, others connected who are no members.
    for (user, workspace_type) in [
        (connected, "Slack"),
        (invited, "Slack"),
        (outsider, "Slack"),
        (removed, "MicrosoftTeams"),
    ] {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
                   "authToken", "workspaceUserId", "workspaceType", "miscData", "createdAt",
                   "updatedAt") VALUES ($1, 1, $2, $3, 'token', 'U1', $4, '{}', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(user)
        .bind(workspace_type)
        .execute(&pool)
        .await?;
    }

    let owner = user_headers(leak(connected.to_string()), leak(project.to_string()));
    let ask = |workspace_type: &'static str, headers: Vec<(&'static str, &'static str)>| {
        let router = router.clone();
        async move {
            let response = send(
                &router,
                Method::GET,
                &format!("/api/workspace-ask-to-connect/{workspace_type}"),
                &headers,
                None,
            )
            .await?;
            let cache_control = response.header("cache-control").map(str::to_string);
            let answered: TestResult<_> = Ok((cache_control, answer(&response)?));
            answered
        }
    };

    let (cache_control, status) = ask("Slack", owner.clone()).await?;
    assert_eq!(cache_control.as_deref(), Some(NO_CACHE));
    assert_eq!(
        status,
        (
            StatusCode::OK,
            json!({ "memberCount": 2, "connectedCount": 1, "run": null })
        )
    );
    assert_eq!(
        ask("MicrosoftTeams", owner.clone()).await?.1,
        (
            StatusCode::OK,
            json!({ "memberCount": 2, "connectedCount": 0, "run": null })
        )
    );

    // The last run, as a server asking keeps it in the cache under Node's
    // key: one that says it is asking, with no server holding its lock,
    // stopped.
    let key = format!("{}:Slack", project.to_string().to_lowercase());
    state
        .workspace_cache
        .set(
            &format!("workspace-ask-to-connect-run-{key}"),
            json!({
                "state": "asking",
                "startedAt": "2026-12-16T10:00:00.000Z",
                "askedByName": "Ada Lovelace",
                "toAskCount": 3,
                "askedCount": 1,
                "notFoundCount": 1,
                "failedCount": 0,
                "notFoundNames": ["Grace Hopper"]
            })
            .to_string(),
            Duration::from_secs(60),
        )
        .await?;
    let run = |state: &str| {
        json!({
            "memberCount": 2,
            "connectedCount": 1,
            "run": {
                "state": state,
                "startedAt": "2026-12-16T10:00:00.000Z",
                "finishedAt": null,
                "askedByName": "Ada Lovelace",
                "toAskCount": 3,
                "askedCount": 1,
                "notFoundCount": 1,
                "failedCount": 0,
                "notFoundNames": ["Grace Hopper"]
            }
        })
    };
    assert_eq!(
        ask("Slack", owner.clone()).await?.1,
        (StatusCode::OK, run("stopped"))
    );
    state
        .workspace_cache
        .set(
            &format!("workspace-ask-to-connect-lock-{key}"),
            "a-server".to_string(),
            Duration::from_secs(60),
        )
        .await?;
    assert_eq!(
        ask("Slack", owner.clone()).await?.1,
        (StatusCode::OK, run("asking"))
    );
    // The other workspace's run is its own.
    let (_, (_, teams)) = ask("MicrosoftTeams", owner.clone()).await?;
    assert_eq!(teams["run"], Value::Null);

    // Who may ask, and for what.
    assert_eq!(
        ask("Mattermost", owner.clone()).await?.1,
        thrown(StatusCode::BAD_REQUEST, UNKNOWN_WORKSPACE)
    );
    assert_eq!(
        ask("Mattermost", Vec::new()).await?.1,
        (
            StatusCode::UNAUTHORIZED,
            json!({ "message": AUTHENTICATION_REQUIRED })
        )
    );
    let admin = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(project.to_string()),
        "ProjectAdmin",
    );
    assert_eq!(
        ask("Slack", admin).await?.1,
        (StatusCode::OK, run("asking"))
    );
    let member = member_headers(
        leak(Uuid::new_v4().to_string()),
        leak(project.to_string()),
        "ProjectMember",
    );
    assert_eq!(
        ask("Slack", member).await?.1,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, ASK_TO_CONNECT_REFUSED)
    );
    assert_eq!(
        ask("Slack", api_key_headers(leak(project.to_string())))
            .await?
            .1,
        thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
    );
    Ok(())
}

/// A Notification Logs row as a test reads it: its action, status, words, channel, user and
/// incident.
type LogRow = (
    String,
    String,
    String,
    Option<String>,
    Option<Uuid>,
    Option<Uuid>,
);

/// A rule of `project`, as the rule form writes it.
async fn insert_rule(
    pool: &PgPool,
    project: Uuid,
    name: &str,
    workspace_type: &str,
    event_type: &str,
    rule: Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "WorkspaceNotificationRule" ("_id", "version", "projectId", "name",
               "workspaceType", "eventType", "notificationRule", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(project)
    .bind(name)
    .bind(workspace_type)
    .bind(event_type)
    .bind(rule)
    .execute(pool)
    .await?;
    Ok(id)
}

/// A user of `project`'s team, their Slack account connected when `slack_account` names one.
async fn insert_member(
    pool: &PgPool,
    project: Uuid,
    team: Uuid,
    slack_account: Option<&str>,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified",
               "createdAt", "updatedAt") VALUES ($1, 1, $2, 'Ada Lovelace', $3, true, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(format!("{}@example.com", id.simple()))
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
               "hasAcceptedInvitation", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, $3, $4, TRUE, NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(team)
    .bind(id)
    .execute(pool)
    .await?;
    if let Some(account) = slack_account {
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
                   "authToken", "workspaceUserId", "workspaceType", "miscData", "createdAt",
                   "updatedAt") VALUES ($1, 1, $2, $3, 'token', $4, 'Slack', '{}', NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(id)
        .bind(account)
        .execute(pool)
        .await?;
    }
    Ok(id)
}

#[tokio::test]
async fn a_test_of_a_rule_opens_its_channel_invites_the_tester_and_posts_where_it_posts(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let slack = format!("http://{}/api", listener.local_addr()?);
    let calls = Arc::new(parking_lot::Mutex::new(Vec::<(String, Value)>::new()));
    let seen = Arc::clone(&calls);
    let fake = Router::new().route(
        "/api/{method}",
        any(move |Path(method): Path<String>, body: Bytes| {
            let seen = Arc::clone(&seen);
            async move {
                let sent: Value = serde_json::from_slice(&body)
                    .unwrap_or_else(|_| json!(String::from_utf8_lossy(&body)));
                seen.lock().push((method.clone(), sent.clone()));
                let name = sent["name"].as_str().unwrap_or_default().to_string();
                Json(match method.as_str() {
                    // The first name is somebody's already: the next one is free.
                    "conversations.create" if !name.ends_with("-2") => {
                        json!({ "ok": false, "error": "name_taken" })
                    }
                    "conversations.create" => {
                        json!({ "ok": true, "channel": { "id": "C_TEST", "name": name } })
                    }
                    "conversations.invite" => json!({ "ok": true }),
                    "conversations.info" => {
                        json!({ "ok": true, "channel": { "id": "C_TEST", "name": "test-channel" } })
                    }
                    "conversations.list" => json!({
                        "ok": true,
                        "channels": [{ "id": "C_OPS", "name": "ops" }, { "id": "C_OLD", "name": "old" }]
                    }),
                    "conversations.members" => json!({ "ok": true, "members": ["U_BOT"] }),
                    "chat.postMessage" if sent["channel"] == json!("C_OLD") => {
                        json!({ "ok": false, "error": "is_archived" })
                    }
                    "chat.postMessage" => {
                        json!({ "ok": true, "ts": "1.1", "channel": sent["channel"] })
                    }
                    _ => json!({ "ok": false, "error": "unknown_method" }),
                })
            }
        }),
    );
    tokio::spawn(async move {
        let _ = axum::serve(listener, fake).await;
    });
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let state = Arc::new(
        PlatformDomainState::with_components(
            PlatformConfig::default(),
            Arc::new(PgPlatformStore::new(
                pool.clone(),
                &PlatformConfig::default(),
            )),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(Arc::clone(&service))
        .with_workspace_bot_posts(
            WorkspaceBotPosts::new(pool.clone(), Arc::clone(&service))
                .with_slack_client(SlackClient::new(slack, false)),
        ),
    );
    let router = common::router(state);
    let (project, other) = (Uuid::new_v4(), Uuid::new_v4());
    ensure_project(&pool, project).await?;
    ensure_project(&pool, other).await?;
    let mut connection = Map::new();
    connection.insert("projectId".into(), json!(project.to_string()));
    connection.insert("workspaceType".into(), json!("Slack"));
    connection.insert("workspaceProjectId".into(), json!("T1"));
    connection.insert("authToken".into(), json!("xoxb-1"));
    connection.insert("miscData".into(), json!({ "botUserId": "U_BOT" }));
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("the schema has the table")?,
            connection,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, 'Team', $3, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(format!("t-{}", team.simple()))
    .execute(&pool)
    .await?;
    let tester = insert_member(&pool, project, team, Some("U_TESTER")).await?;
    let unconnected = insert_member(&pool, project, team, None).await?;
    let test = |rule: Uuid, user: Uuid| {
        let router = router.clone();
        async move {
            let headers = user_headers(leak(user.to_string()), leak(project.to_string()));
            let response = send(
                &router,
                Method::POST,
                &format!("/api/workspace-notification-rule/test/{rule}"),
                &headers,
                None,
            )
            .await?;
            answer(&response)
        }
    };
    let posted = |calls: &[(String, Value)]| -> Vec<Value> {
        calls
            .iter()
            .filter(|(method, _)| method == "chat.postMessage")
            .map(|(_, sent)| sent["channel"].clone())
            .collect()
    };

    // A rule that opens a channel per incident and posts to #ops: the test opens one under the
    // first free name, invites the person testing, and posts in both.
    let rule = insert_rule(
        &pool,
        project,
        "Critical *incidents*",
        "Slack",
        "Incident",
        json!({
            "shouldCreateNewChannel": true,
            "shouldPostToExistingChannel": true,
            "existingChannelNames": "ops",
            "filters": []
        }),
    )
    .await?;
    assert_eq!(test(rule, tester).await?, (StatusCode::OK, json!({})));
    let sent = calls.lock().clone();
    let names: Vec<&str> = sent
        .iter()
        .filter(|(method, _)| method == "conversations.create")
        .filter_map(|(_, sent)| sent["name"].as_str())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let letters = names[0]
        .strip_prefix("test-")
        .ok_or("a test channel's name")?;
    assert_eq!(letters.len(), 5);
    assert!(letters.chars().all(|c| c.is_ascii_lowercase()), "{letters}");
    assert_eq!(names[1], format!("{}-2", names[0]));
    let invites: Vec<&Value> = sent
        .iter()
        .filter(|(method, _)| method == "conversations.invite")
        .map(|(_, sent)| sent)
        .collect();
    assert_eq!(
        invites,
        vec![&json!({ "channel": "C_TEST", "users": "U_TESTER" })]
    );
    assert_eq!(posted(&sent), vec![json!("C_TEST"), json!("C_OPS")]);
    let message = sent
        .iter()
        .find(|(method, _)| method == "chat.postMessage")
        .map(|(_, sent)| sent.to_string())
        .unwrap_or_default();
    assert!(
        message.contains("This is a test message for rule"),
        "{message}"
    );

    let logs: Vec<LogRow> = sqlx::query_as(
        r#"SELECT "actionType", "status", "statusMessage", "channelId", "userId", "incidentId"
               FROM "WorkspaceNotificationLog" WHERE "projectId" = $1
               ORDER BY "createdAt", "actionType""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let without_order = |mut rows: Vec<LogRow>| {
        rows.sort();
        rows
    };
    let row = |action: &str, message: &str, channel: &str, user: Option<Uuid>| {
        (
            action.to_string(),
            "Success".to_string(),
            message.to_string(),
            Some(channel.to_string()),
            user,
            None,
        )
    };
    assert_eq!(
        without_order(logs),
        without_order(vec![
            row(
                "CreateChannel",
                "Channel created successfully",
                "C_TEST",
                None
            ),
            row(
                "InviteUser",
                "User invited to channel successfully",
                "C_TEST",
                Some(tester)
            ),
            row(
                "SendMessage",
                "Test message posted to workspace channel",
                "C_TEST",
                Some(tester)
            ),
            row(
                "SendMessage",
                "Test message posted to workspace channel",
                "C_OPS",
                Some(tester)
            ),
        ])
    );

    // The channel opened and the invitation say so in Node's words; the posts say the message.
    let said: Vec<(String, Option<String>)> = sqlx::query_as(
        r#"SELECT "actionType", "message" FROM "WorkspaceNotificationLog"
           WHERE "projectId" = $1 AND "actionType" IN ('CreateChannel', 'InviteUser')
           ORDER BY "actionType""#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    let opened = format!("Channel \"{}-2\" was created", names[0]);
    let invited = format!("User was invited to channel \"{}-2\"", names[0]);
    assert_eq!(
        said,
        vec![
            ("CreateChannel".to_string(), Some(opened)),
            ("InviteUser".to_string(), Some(invited)),
        ]
    );

    // An existing channel that is not there is said before anything is posted.
    calls.lock().clear();
    let missing = insert_rule(
        &pool,
        project,
        "Missing",
        "Slack",
        "Incident",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops, missing" }),
    )
    .await?;
    assert_eq!(
        test(missing, tester).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "The Slack channel #missing was not found. If it is a private channel, invite OneUptime's bot to it in Slack."
        )
    );
    assert!(posted(&calls.lock()).is_empty());

    // A channel that does not take the message is said, and written in Notification Logs.
    let archived = insert_rule(
        &pool,
        project,
        "Archived",
        "Slack",
        "Incident",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "old" }),
    )
    .await?;
    let (status, body) = test(archived, tester).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    let said = body["error"].as_str().unwrap_or_default();
    assert!(
        said.starts_with(
            "Cannot post message to channel. Failed to send test message to some channels: Channel old: "
        ),
        "{said}"
    );
    let failed: Vec<(String, String, Option<Uuid>)> = sqlx::query_as(
        r#"SELECT "status", "channelName", "userId" FROM "WorkspaceNotificationLog"
           WHERE "projectId" = $1 AND "status" = 'Error'"#,
    )
    .bind(project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        failed,
        vec![("Error".to_string(), "old".to_string(), Some(tester))]
    );

    // Whoever has not connected their own account is told to.
    assert_eq!(
        test(rule, unconnected).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "This account is not connected to Slack. Please go to User Settings and connect the account."
        )
    );

    // A workspace the project is not connected to is said, in Node's words.
    let teams = insert_rule(
        &pool,
        project,
        "Teams",
        "MicrosoftTeams",
        "Incident",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops" }),
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "authToken", "workspaceUserId", "workspaceType", "miscData", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, $3, 'token', 'teams-user', 'MicrosoftTeams', '{}', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(tester)
    .execute(&pool)
    .await?;
    assert_eq!(
        test(teams, tester).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "This project is not connected to MicrosoftTeams. Please go to Project Settings and connect the account."
        )
    );

    // Another project's rule, and one that does not exist, are nobody's to test.
    let theirs = insert_rule(
        &pool,
        other,
        "Theirs",
        "Slack",
        "Incident",
        json!({ "shouldPostToExistingChannel": true, "existingChannelNames": "ops" }),
    )
    .await?;
    for not_theirs in [theirs, Uuid::new_v4()] {
        assert_eq!(
            test(not_theirs, tester).await?,
            thrown(StatusCode::UNPROCESSABLE_ENTITY, NOT_AUTHORIZED_FOR_PROJECT)
        );
    }
    assert!(posted(&calls.lock())
        .iter()
        .all(|channel| channel == "C_OLD"));
    Ok(())
}

// ============================================================================
// Who is in a record's channels, and adding people to them
// ============================================================================

/// A request a fake workspace got: its method or path, and what it sent - a
/// form or JSON, read as JSON.
type Seen = Arc<parking_lot::Mutex<Vec<(String, Value)>>>;

/// What a request sent: JSON, else a form, as a JSON object of its fields.
fn sent_body(body: &Bytes) -> Value {
    serde_json::from_slice(body).unwrap_or_else(|_| {
        Value::Object(
            url::form_urlencoded::parse(body)
                .map(|(key, value)| (key.into_owned(), json!(value.into_owned())))
                .collect(),
        )
    })
}

/// A Slack channel as the fake Slack keeps it.
#[derive(Clone)]
struct FakeSlackChannel {
    name: &'static str,
    is_private: bool,
    is_archived: bool,
    /// Whether the app is in it: a public channel it is not in is joined before an invitation.
    app_in: bool,
    members: Vec<String>,
}

/// A fake Slack Web API: channels, people and the answers Slack gives.
#[derive(Default)]
struct FakeSlack {
    channels: std::collections::HashMap<String, FakeSlackChannel>,
    /// Slack's own user objects, by id.
    users: std::collections::HashMap<String, Value>,
    /// Who has an email address.
    emails: std::collections::HashMap<String, String>,
}

fn slack_refused(code: &str) -> Value {
    json!({ "ok": false, "error": code })
}

impl FakeSlack {
    fn answer(&mut self, method: &str, sent: &Value) -> Value {
        let field = |key: &str| sent[key].as_str().unwrap_or_default().to_string();
        let channel_id = field("channel");
        match method {
            "conversations.info" => match self.channels.get(&channel_id) {
                Some(channel) => json!({ "ok": true, "channel": {
                    "id": channel_id, "name": channel.name, "is_private": channel.is_private,
                    "is_archived": channel.is_archived, "is_member": channel.app_in
                } }),
                None => slack_refused("channel_not_found"),
            },
            "conversations.members" => match self.channels.get(&channel_id) {
                Some(channel) => {
                    // Two to a page, so a channel is read page by page.
                    let from: usize = field("cursor").parse().unwrap_or(0);
                    let page: Vec<&String> = channel.members.iter().skip(from).take(2).collect();
                    let next = if from + 2 < channel.members.len() {
                        (from + 2).to_string()
                    } else {
                        String::new()
                    };
                    json!({ "ok": true, "members": page, "response_metadata": { "next_cursor": next } })
                }
                None => slack_refused("channel_not_found"),
            },
            "users.info" => match self.users.get(&field("user")) {
                Some(user) => json!({ "ok": true, "user": user }),
                None => slack_refused("user_not_found"),
            },
            "users.lookupByEmail" => match self
                .emails
                .get(&field("email"))
                .and_then(|id| self.users.get(id))
            {
                Some(user) => json!({ "ok": true, "user": user }),
                None => slack_refused("users_not_found"),
            },
            "conversations.join" => match self.channels.get_mut(&channel_id) {
                Some(channel) if !channel.is_private => {
                    channel.app_in = true;
                    json!({ "ok": true })
                }
                Some(_) => slack_refused("method_not_supported_for_channel_type"),
                None => slack_refused("channel_not_found"),
            },
            "conversations.invite" => {
                let user = field("users");
                let is_guest = self
                    .users
                    .get(&user)
                    .is_some_and(|user| user["is_restricted"] == json!(true));
                match self.channels.get_mut(&channel_id) {
                    None => slack_refused("channel_not_found"),
                    Some(channel) if channel.is_archived => slack_refused("is_archived"),
                    Some(channel) if !channel.app_in => slack_refused("not_in_channel"),
                    Some(channel) if channel.members.contains(&user) => {
                        slack_refused("already_in_channel")
                    }
                    Some(_) if is_guest => slack_refused("user_is_restricted"),
                    Some(channel) => {
                        channel.members.push(user);
                        json!({ "ok": true })
                    }
                }
            }
            _ => slack_refused("unknown_method"),
        }
    }
}

/// A Slack user object.
fn slack_user(id: &str, name: &str, email: &str, flags: &[&str]) -> Value {
    let mut user = json!({ "id": id, "name": name.to_lowercase(), "profile": { "real_name": name, "email": email } });
    for flag in flags {
        user[*flag] = json!(true);
    }
    user
}

/// A person of `project`: a member of `team` when `team` names one (an invitation they accepted,
/// unless `accepted` is false), with the name and address given.
pub(crate) async fn insert_person(
    pool: &PgPool,
    project: Uuid,
    team: Option<Uuid>,
    accepted: bool,
    name: &str,
    email: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified",
               "createdAt", "updatedAt") VALUES ($1, 1, $2, $3, $4, true, NOW(), NOW())"#,
    )
    .bind(id)
    .bind(email)
    .bind(name)
    .bind(format!("u-{}", id.simple()))
    .execute(pool)
    .await?;
    if let Some(team) = team {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId",
                   "hasAcceptedInvitation", "inviteeName", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, $4, $5, $6, NOW(), NOW())"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(team)
        .bind(id)
        .bind(accepted)
        .bind((!accepted).then_some("Invited Ivy"))
        .execute(pool)
        .await?;
    }
    Ok(id)
}

/// A team of `project`.
pub(crate) async fn insert_team(pool: &PgPool, project: Uuid, name: &str) -> TestResult<Uuid> {
    let team = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, $3, $4, NOW(), NOW())"#,
    )
    .bind(team)
    .bind(project)
    .bind(name)
    .bind(format!("t-{}", team.simple()))
    .execute(pool)
    .await?;
    Ok(team)
}

/// The account `user` connected in a workspace, in `project`.
pub(crate) async fn connect_account(
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
    workspace_type: &str,
    account: &str,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
               "authToken", "workspaceUserId", "workspaceType", "miscData", "createdAt",
               "updatedAt") VALUES ($1, 1, $2, $3, 'token', $4, $5, '{}', NOW(), NOW())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(user)
    .bind(account)
    .bind(workspace_type)
    .execute(pool)
    .await?;
    Ok(())
}

/// The project's connection to a workspace, its token encrypted as Node keeps it.
async fn connect_project(
    service: &PgService,
    project: Uuid,
    workspace_type: &str,
    workspace_project_id: &str,
    token: &str,
    misc_data: Value,
) -> TestResult {
    let mut connection = Map::new();
    connection.insert("projectId".into(), json!(project.to_string()));
    connection.insert("workspaceType".into(), json!(workspace_type));
    connection.insert("workspaceProjectId".into(), json!(workspace_project_id));
    connection.insert("authToken".into(), json!(token));
    connection.insert("miscData".into(), misc_data);
    service
        .create(
            find_table("WorkspaceProjectAuthToken").ok_or("the schema has the table")?,
            connection,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    Ok(())
}

/// Serves `fake` on a port of this machine; its address.
async fn serve(fake: Router) -> TestResult<String> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = format!("http://{}", listener.local_addr()?);
    tokio::spawn(async move {
        let _ = axum::serve(listener, fake).await;
    });
    Ok(address)
}

/// The platform over `pool`, its bots posting through `slack` and to servers on this machine.
fn members_state(pool: &PgPool, service: &Arc<PgService>, slack: &str) -> Arc<PlatformDomainState> {
    Arc::new(
        PlatformDomainState::with_components(
            PlatformConfig::default(),
            Arc::new(PgPlatformStore::new(
                pool.clone(),
                &PlatformConfig::default(),
            )),
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_hooked_service(Arc::clone(service))
        .with_workspace_bot_posts(
            WorkspaceBotPosts::new(pool.clone(), Arc::clone(service))
                .with_slack_client(SlackClient::new(format!("{slack}/api"), false))
                .with_ssrf_policy(ou_http_kit::SsrfPolicy {
                    allowlist: ou_http_kit::AllowlistEntry::parse("127.0.0.1")
                        .into_iter()
                        .collect(),
                    ..ou_http_kit::SsrfPolicy::default()
                }),
        ),
    )
}

/// The `ChannelMemberAdded` entries of an incident's feed: what each says, and who it is by.
async fn channel_feed(pool: &PgPool, incident: Uuid) -> TestResult<Vec<(String, Option<Uuid>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "userId" FROM "IncidentFeed"
           WHERE "incidentId" = $1 AND "incidentFeedEventType" = 'ChannelMemberAdded'
           ORDER BY "createdAt""#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await?)
}

/// An invitation on Notification Logs: whom, into which channel, its status and what it says.
type Invitation = (Option<Uuid>, String, String, String);

/// The invitations an incident's Notification Logs hold.
async fn invitations(pool: &PgPool, incident: Uuid) -> TestResult<Vec<Invitation>> {
    Ok(sqlx::query_as(
        r#"SELECT "userId", "channelId", "status", "message" FROM "WorkspaceNotificationLog"
           WHERE "incidentId" = $1 AND "actionType" = 'InviteUser' ORDER BY "createdAt""#,
    )
    .bind(incident)
    .fetch_all(pool)
    .await?)
}

#[tokio::test]
async fn a_records_slack_channel_lists_its_people_and_takes_the_people_a_member_adds() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let team = insert_team(&pool, project, "Responders").await?;
    let ada = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Ada Lovelace",
        "ada@acme.test",
    )
    .await?;
    let bob = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Bob Jones",
        "bob@acme.test",
    )
    .await?;
    let carol = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Carol Lee",
        "carol@acme.test",
    )
    .await?;
    let gwen = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Gwen Guest",
        "gwen@acme.test",
    )
    .await?;
    let ivy = insert_person(
        &pool,
        project,
        Some(team),
        false,
        "Ivy Own Name",
        "ivy@acme.test",
    )
    .await?;
    let oscar = insert_person(
        &pool,
        project,
        None,
        true,
        "Oscar Outside",
        "oscar@acme.test",
    )
    .await?;
    let lea = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Lea Left",
        "lea@acme.test",
    )
    .await?;
    sqlx::query(r#"UPDATE "TeamMember" SET "deletedAt" = NOW() WHERE "userId" = $1"#)
        .bind(lea)
        .execute(&pool)
        .await?;
    connect_account(&pool, project, ada, "Slack", "U0ADA").await?;

    let slack = Arc::new(parking_lot::Mutex::new(FakeSlack::default()));
    {
        let mut fake = slack.lock();
        for (id, name, is_private, is_archived, app_in, members) in [
            (
                "C0INC42",
                "inc-42",
                true,
                false,
                true,
                vec![
                    "U0BOT",
                    "U0ADA",
                    "U0BOB",
                    "U0STRANGER",
                    "U0APP",
                    "U0GONE",
                    "USLACKBOT",
                ],
            ),
            ("C0PUB", "inc-42-public", false, false, false, vec!["U0BOB"]),
            ("C0OLD", "inc-41", false, true, true, vec!["U0BOB"]),
        ] {
            fake.channels.insert(
                id.to_string(),
                FakeSlackChannel {
                    name,
                    is_private,
                    is_archived,
                    app_in,
                    members: members.into_iter().map(str::to_string).collect(),
                },
            );
        }
        for user in [
            slack_user("U0BOB", "Bobby Slack", "BOB@acme.test", &[]),
            slack_user("U0STRANGER", "Slack Stranger", "stranger@else.test", &[]),
            slack_user("U0APP", "Some App", "", &["is_bot"]),
            slack_user("U0GONE", "Gone Person", "gone@acme.test", &["deleted"]),
            slack_user("U0CAROL", "Carol Slack", "carol@acme.test", &[]),
            slack_user("U0GWEN", "Gwen Slack", "gwen@acme.test", &["is_restricted"]),
        ] {
            let id = user["id"].as_str().unwrap_or_default().to_string();
            let email = user["profile"]["email"]
                .as_str()
                .unwrap_or_default()
                .to_lowercase();
            if !email.is_empty() {
                fake.emails.insert(email, id.clone());
            }
            fake.users.insert(id, user);
        }
    }
    let seen: Seen = Arc::default();
    let (state_of_fake, calls) = (Arc::clone(&slack), Arc::clone(&seen));
    let address = serve(Router::new().route(
        "/api/{method}",
        any(move |Path(method): Path<String>, body: Bytes| {
            let (fake, calls) = (Arc::clone(&state_of_fake), Arc::clone(&calls));
            async move {
                let sent = sent_body(&body);
                calls.lock().push((method.clone(), sent.clone()));
                let answer = fake.lock().answer(&method, &sent);
                Json(answer)
            }
        }),
    ))
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    connect_project(
        &service,
        project,
        "Slack",
        "T0ACME",
        "xoxb-1",
        json!({ "teamId": "T0ACME", "botUserId": "U0BOT" }),
    )
    .await?;
    let router = common::router(members_state(&pool, &service, &address));
    let incident = insert_incident(
        &pool,
        project,
        Some(json!([
            { "workspaceType": "Slack", "id": "C0INC42", "name": "inc-42" },
            { "workspaceType": "Slack", "id": "C0PUB", "name": "inc-42-public" },
            { "workspaceType": "Slack", "id": "C0OLD", "name": "inc-41" },
            { "workspaceType": "MicrosoftTeams", "id": "19:abc@thread.tacv2", "name": "inc-42", "teamId": "11111111-2222-3333-4444-555555555555" }
        ])),
    )
    .await?;
    let owner = user_headers(leak(ada.to_string()), leak(project.to_string()));
    let read = |headers: Vec<(&'static str, &'static str)>| {
        let router = router.clone();
        async move {
            answer(
                &send(
                    &router,
                    Method::GET,
                    &format!("/api/workspace-channel-members/incident/{incident}"),
                    &headers,
                    None,
                )
                .await?,
            )
        }
    };
    let add = |body: Value| {
        let (router, owner) = (router.clone(), owner.clone());
        async move {
            answer(
                &send_json(
                    &router,
                    Method::POST,
                    &format!("/api/workspace-channel-members/incident/{incident}/add"),
                    &owner,
                    &body,
                )
                .await?,
            )
        }
    };
    let methods = |seen: &Seen| -> Vec<String> {
        seen.lock()
            .iter()
            .map(|(method, _)| method.clone())
            .collect()
    };

    // Who is in each channel: OneUptime's name for a connected account and for one with a member's
    // address, Slack's for anybody else, the viewer first; apps, bots and deactivated accounts are
    // nobody. The Teams channel is managed in Teams, and Teams is not connected.
    let (status, body) = read(owner.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["canAddPeople"], json!(true));
    let channels = body["channels"].as_array().cloned().unwrap_or_default();
    assert_eq!(channels.len(), 4, "{body}");
    assert_eq!(
        channels[0],
        json!({
            "channelId": "C0INC42",
            "workspaceType": "Slack",
            "name": "inc-42",
            "url": "https://slack.com/app_redirect?channel=C0INC42&team=T0ACME",
            "isPrivate": true,
            "state": "members",
            "people": [
                { "key": "U0ADA", "name": "Ada Lovelace", "userId": ada.to_string(), "isViewer": true },
                { "key": "U0BOB", "name": "Bob Jones", "userId": bob.to_string() },
                { "key": "U0STRANGER", "name": "Slack Stranger" }
            ],
            "peopleCount": 3,
            "viewer": "in"
        })
    );
    assert_eq!(channels[1]["state"], json!("members"));
    assert_eq!(channels[1]["isPrivate"], json!(false));
    assert_eq!(channels[1]["viewer"], json!("not-in"));
    assert_eq!(channels[2]["state"], json!("archived"));
    assert_eq!(
        channels[3],
        json!({
            "channelId": "19:abc@thread.tacv2",
            "workspaceType": "MicrosoftTeams",
            "name": "inc-42",
            "url": "https://teams.microsoft.com/l/channel/19%3Aabc%40thread.tacv2/inc-42?groupId=11111111-2222-3333-4444-555555555555",
            "isPrivate": null,
            "state": "not-connected",
            "people": [],
            "peopleCount": 0,
            "viewer": "not-found"
        })
    );
    let asked_names: Vec<String> = seen
        .lock()
        .iter()
        .filter(|(method, _)| method == "users.info")
        .map(|(_, sent)| sent["user"].as_str().unwrap_or_default().to_string())
        .collect();
    assert!(
        !asked_names.contains(&"U0ADA".to_string()),
        "a connected account is not asked about: {asked_names:?}"
    );
    assert!(
        asked_names.contains(&"U0STRANGER".to_string()),
        "{asked_names:?}"
    );
    assert!(
        !asked_names.contains(&"U0BOT".to_string())
            && !asked_names.contains(&"USLACKBOT".to_string())
    );

    // The names come from the cache on the next read: no users.info at all.
    seen.lock().clear();
    let (_, again) = read(owner.clone()).await?;
    assert_eq!(again["channels"][0], channels[0]);
    assert!(
        !methods(&seen).contains(&"users.info".to_string()),
        "{:?}",
        methods(&seen)
    );

    // Somebody who may only read incidents may not add people, and is told so.
    let reader = Uuid::new_v4();
    let reader_headers = member_headers(
        leak(reader.to_string()),
        leak(project.to_string()),
        "ReadProjectIncident",
    );
    let (status, body) = read(reader_headers.clone()).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(body["canAddPeople"], json!(false));
    assert_eq!(body["channels"][0]["viewer"], json!("not-found"));
    let response = send_json(
        &router,
        Method::POST,
        &format!("/api/workspace-channel-members/incident/{incident}/add"),
        &reader_headers,
        &json!({ "channelId": "C0INC42", "userIds": [reader.to_string()] }),
    )
    .await?;
    assert_eq!(
        answer(&response)?,
        thrown(
            StatusCode::UNPROCESSABLE_ENTITY,
            "You do not have permission to add people to this incident's channel: it needs permission to edit the incident."
        )
    );

    // Adding: each person on their own. Carol is found by her address and invited, Bob is in it
    // already, Oscar never was in the project: he is not looked up, and he is "Someone" to it. Gwen
    // is a guest Slack will not let in, Ivy is only invited to the project, named as the project
    // named her, and Lea has left it, which knows her name still.
    seen.lock().clear();
    let (status, body) = add(json!({
        "channelId": "C0INC42",
        "userIds": [carol.to_string(), bob.to_string(), oscar.to_string(), gwen.to_string(), ivy.to_string(), lea.to_string()]
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "results": [
            { "userId": carol.to_string(), "name": "Carol Lee", "outcome": "added" },
            { "userId": bob.to_string(), "name": "Bob Jones", "outcome": "already-in" },
            { "userId": oscar.to_string(), "name": "Someone", "outcome": "not-project-member" },
            { "userId": gwen.to_string(), "name": "Gwen Guest", "outcome": "guest" },
            { "userId": ivy.to_string(), "name": "Invited Ivy", "outcome": "not-project-member" },
            { "userId": lea.to_string(), "name": "Lea Left", "outcome": "not-project-member" }
        ] })
    );
    let lookups: Vec<Value> = seen
        .lock()
        .iter()
        .filter(|(method, _)| method == "users.lookupByEmail")
        .map(|(_, sent)| sent["email"].clone())
        .collect();
    assert_eq!(
        lookups,
        vec![
            json!("carol@acme.test"),
            json!("bob@acme.test"),
            json!("gwen@acme.test")
        ]
    );
    let invites: Vec<Value> = seen
        .lock()
        .iter()
        .filter(|(method, _)| method == "conversations.invite")
        .map(|(_, sent)| sent["users"].clone())
        .collect();
    assert_eq!(invites, vec![json!("U0CAROL"), json!("U0GWEN")]);
    // One feed entry, by Ada, for the one person added; the invitation on Notification Logs.
    let feed = channel_feed(&pool, incident).await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert_eq!(feed[0].1, Some(ada));
    assert!(
        feed[0].0.starts_with("👥 Added **[Carol Lee]("),
        "{}",
        feed[0].0
    );
    assert!(
        feed[0].0.contains(&format!("/{project}/users/{carol})**")),
        "{}",
        feed[0].0
    );
    assert!(
        feed[0].0.ends_with(" to the Slack channel [#inc-42](https://slack.com/app_redirect?channel=C0INC42&team=T0ACME)."),
        "{}",
        feed[0].0
    );
    assert_eq!(
        invitations(&pool, incident).await?,
        vec![(
            Some(carol),
            "C0INC42".to_string(),
            "Success".to_string(),
            "User was invited to channel \"inc-42\"".to_string()
        )]
    );

    // A public channel the app was taken out of: it joins first, once, then invites. Ada joins it
    // herself, and the whole team is added beside her, each once.
    seen.lock().clear();
    let (status, body) = add(json!({ "channelId": "C0PUB", "userIds": [ada.to_string()], "teamIds": [team.to_string()] })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let outcomes: Vec<(String, String)> = body["results"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|result| {
            (
                result["userId"].as_str().unwrap_or_default().to_string(),
                result["outcome"].as_str().unwrap_or_default().to_string(),
            )
        })
        .collect();
    assert_eq!(
        outcomes[0],
        (ada.to_string(), "added".to_string()),
        "{body}"
    );
    assert!(
        outcomes.contains(&(bob.to_string(), "already-in".to_string())),
        "{body}"
    );
    assert!(
        outcomes.contains(&(carol.to_string(), "added".to_string())),
        "{body}"
    );
    assert!(
        outcomes.contains(&(gwen.to_string(), "guest".to_string())),
        "{body}"
    );
    // Ivy has not accepted: the team's people who accepted are added, not her.
    assert!(
        !outcomes.iter().any(|(user, _)| *user == ivy.to_string()),
        "{body}"
    );
    assert_eq!(outcomes.len(), 4, "{body}");
    assert_eq!(
        methods(&seen)
            .iter()
            .filter(|method| *method == "conversations.join")
            .count(),
        1
    );
    let feed = channel_feed(&pool, incident).await?;
    assert_eq!(feed.len(), 2, "{feed:?}");
    assert!(
        feed[1].0.starts_with("👥 Joined the Slack channel [#inc-42-public](https://slack.com/app_redirect?channel=C0PUB&team=T0ACME) and added **[Carol Lee]("),
        "{}",
        feed[1].0
    );

    // A channel that can take nobody is said so, and nobody is invited.
    seen.lock().clear();
    assert_eq!(
        add(json!({ "channelId": "C0OLD", "userIds": [carol.to_string()] })).await?,
        (
            StatusCode::OK,
            json!({ "channelState": "archived", "results": [] })
        )
    );
    assert!(!methods(&seen).contains(&"conversations.invite".to_string()));
    // Only into the record's own channels; never into a Microsoft Teams one.
    assert_eq!(
        add(json!({ "channelId": "C0ELSEWHERE", "userIds": [carol.to_string()] })).await?,
        thrown(
            StatusCode::NOT_FOUND,
            "This channel is not one of this incident's channels."
        )
    );
    assert_eq!(
        add(json!({ "channelId": "19:abc@thread.tacv2", "userIds": [carol.to_string()] })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "People are added to a Microsoft Teams channel in Microsoft Teams: its team, or for a private channel its owners, decide who can open it."
        )
    );
    // A team of another project adds nobody, and is said to have nobody in it.
    let other_project = Uuid::new_v4();
    ensure_project(&pool, other_project).await?;
    let their_team = insert_team(&pool, other_project, "Theirs").await?;
    insert_person(
        &pool,
        other_project,
        Some(their_team),
        true,
        "Theo",
        "theo@else.test",
    )
    .await?;
    assert_eq!(
        add(json!({ "channelId": "C0INC42", "teamIds": [their_team.to_string()] })).await?,
        thrown(
            StatusCode::BAD_REQUEST,
            "The team you picked has nobody in it yet."
        )
    );
    Ok(())
}

/// A Mattermost id: 26 lowercase letters and digits.
fn mattermost_id(seed: char) -> String {
    std::iter::repeat_n(seed, 26).collect()
}

/// A Mattermost channel as the fake keeps it: its name, its type, whether it is archived, and
/// who is in it.
type FakeChannel = (String, String, bool, Vec<String>);

/// A fake Mattermost server and Matrix homeserver in one: what the channel card asks of each.
#[derive(Default)]
struct FakeServers {
    /// Mattermost's channels, by id.
    channels: std::collections::HashMap<String, FakeChannel>,
    /// Mattermost's accounts, by id.
    accounts: std::collections::HashMap<String, Value>,
    /// The accounts of the channel's team.
    in_team: Vec<String>,
    /// Matrix rooms: id to joined members (user id, display name).
    rooms: std::collections::HashMap<String, Vec<(String, String)>>,
}

impl FakeServers {
    fn answer(
        &mut self,
        method: &Method,
        path: &str,
        query: &str,
        sent: &Value,
    ) -> (StatusCode, Value) {
        let refused = |status: StatusCode, id: &str| {
            (
                status,
                json!({ "id": id, "message": "refused", "status_code": status.as_u16() }),
            )
        };
        let bot = mattermost_id('b');
        let segments: Vec<&str> = path.trim_start_matches('/').split('/').collect();
        match (method.as_str(), segments.as_slice()) {
            ("GET", ["api", "v4", "channels", id]) => match self.channels.get(*id) {
                Some((name, kind, archived, _)) => (
                    StatusCode::OK,
                    json!({
                        "id": id, "name": name, "type": kind, "team_id": mattermost_id('t'),
                        "delete_at": if *archived { 1 } else { 0 }
                    }),
                ),
                None => refused(StatusCode::NOT_FOUND, "app.channel.get.existing.app_error"),
            },
            ("GET", ["api", "v4", "users"]) => {
                let channel = query
                    .split('&')
                    .find_map(|pair| pair.strip_prefix("in_channel="))
                    .unwrap_or_default();
                match self.channels.get(channel) {
                    Some((_, _, _, members)) if members.contains(&bot) => (
                        StatusCode::OK,
                        Value::Array(
                            members
                                .iter()
                                .filter_map(|id| self.accounts.get(id).cloned())
                                .collect(),
                        ),
                    ),
                    Some(_) => refused(StatusCode::FORBIDDEN, "api.context.permissions.app_error"),
                    None => refused(StatusCode::NOT_FOUND, "app.channel.get.existing.app_error"),
                }
            }
            ("GET", ["api", "v4", "users", "email", email]) => match self
                .accounts
                .values()
                .find(|account| account["email"].as_str() == Some(*email))
            {
                Some(account) => (StatusCode::OK, account.clone()),
                None => refused(StatusCode::NOT_FOUND, "app.user.missing_account.const"),
            },
            ("POST", ["api", "v4", "channels", id, "members"]) => {
                let user = sent["user_id"].as_str().unwrap_or_default().to_string();
                if !self.in_team.contains(&user) {
                    return refused(
                        StatusCode::NOT_FOUND,
                        "app.team.get_member.missing.app_error",
                    );
                }
                match self.channels.get_mut(*id) {
                    Some((_, _, _, members)) => {
                        if !members.contains(&user) {
                            members.push(user);
                        }
                        (
                            StatusCode::CREATED,
                            json!({ "channel_id": id, "user_id": sent["user_id"] }),
                        )
                    }
                    None => refused(StatusCode::NOT_FOUND, "app.channel.get.existing.app_error"),
                }
            }
            ("GET", ["_matrix", "client", "v3", "rooms", room, "joined_members"]) => {
                match self.rooms.get(*room) {
                    Some(members) => (
                        StatusCode::OK,
                        json!({ "joined": members.iter().map(|(id, name)| (id.clone(), json!({ "display_name": name }))).collect::<Map<String, Value>>() }),
                    ),
                    None => (
                        StatusCode::FORBIDDEN,
                        json!({ "errcode": "M_FORBIDDEN", "error": "not in the room" }),
                    ),
                }
            }
            ("GET", ["_matrix", "client", "v3", "rooms", _, "state", "m.room.name"]) => {
                (StatusCode::OK, json!({ "name": "Incident 42 room" }))
            }
            ("POST", ["_matrix", "client", "v3", "rooms", room, "invite"]) => {
                match self.rooms.get_mut(*room) {
                    Some(members) => {
                        members.push((
                            sent["user_id"].as_str().unwrap_or_default().to_string(),
                            String::new(),
                        ));
                        (StatusCode::OK, json!({}))
                    }
                    None => (
                        StatusCode::FORBIDDEN,
                        json!({ "errcode": "M_FORBIDDEN", "error": "not in the room" }),
                    ),
                }
            }
            _ => (
                StatusCode::NOT_FOUND,
                json!({ "id": "api.no_route", "message": path }),
            ),
        }
    }
}

/// A Mattermost account.
fn mattermost_account(
    id: &str,
    username: &str,
    first: &str,
    last: &str,
    email: &str,
    flags: &[(&str, Value)],
) -> Value {
    let mut account = json!({ "id": id, "username": username, "first_name": first, "last_name": last, "email": email, "delete_at": 0 });
    for (key, value) in flags {
        account[*key] = value.clone();
    }
    account
}

#[tokio::test]
async fn a_records_mattermost_and_matrix_channels_list_their_people_and_take_the_people_added(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project = Uuid::new_v4();
    ensure_project(&pool, project).await?;
    let team = insert_team(&pool, project, "Responders").await?;
    let ada = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Ada Lovelace",
        "ada@acme.test",
    )
    .await?;
    let bob = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Bob Jones",
        "bob@acme.test",
    )
    .await?;
    let carol = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Carol Lee",
        "carol@acme.test",
    )
    .await?;
    let dan = insert_person(
        &pool,
        project,
        Some(team),
        true,
        "Dan Brown",
        "dan@acme.test",
    )
    .await?;
    let (bot, ada_mm, bob_mm, carol_mm, dan_mm, ghost_mm, app_mm) = (
        mattermost_id('b'),
        mattermost_id('a'),
        mattermost_id('c'),
        mattermost_id('d'),
        mattermost_id('e'),
        mattermost_id('g'),
        mattermost_id('p'),
    );
    connect_account(&pool, project, ada, "Mattermost", &ada_mm).await?;
    connect_account(&pool, project, ada, "Matrix", "@ada:example.org").await?;
    connect_account(&pool, project, carol, "Matrix", "@carol:example.org").await?;

    let servers = Arc::new(parking_lot::Mutex::new(FakeServers::default()));
    let (private_channel, public_channel) = (mattermost_id('x'), mattermost_id('y'));
    {
        let mut fake = servers.lock();
        fake.channels.insert(
            private_channel.clone(),
            (
                "inc-42".to_string(),
                "P".to_string(),
                false,
                vec![
                    bot.clone(),
                    ada_mm.clone(),
                    bob_mm.clone(),
                    ghost_mm.clone(),
                    app_mm.clone(),
                ],
            ),
        );
        fake.channels.insert(
            public_channel.clone(),
            (
                "inc-42-ops".to_string(),
                "O".to_string(),
                false,
                vec![bob_mm.clone()],
            ),
        );
        for account in [
            mattermost_account(&bot, "oneuptime", "", "", "", &[("is_bot", json!(true))]),
            mattermost_account(&ada_mm, "ada", "Ada", "L", "", &[]),
            mattermost_account(
                &bob_mm,
                "bob",
                "",
                "",
                "bob@acme.test",
                &[("nickname", json!("Bobby"))],
            ),
            mattermost_account(&carol_mm, "carol", "Carol", "Lee", "carol@acme.test", &[]),
            mattermost_account(&dan_mm, "dan", "Dan", "Brown", "dan@acme.test", &[]),
            mattermost_account(
                &ghost_mm,
                "ghost",
                "Gone",
                "Person",
                "",
                &[("delete_at", json!(5))],
            ),
            mattermost_account(&app_mm, "app", "", "", "", &[("is_bot", json!(true))]),
        ] {
            let id = account["id"].as_str().unwrap_or_default().to_string();
            fake.accounts.insert(id, account);
        }
        // Dan's account is outside the channel's team.
        fake.in_team = vec![
            bot.clone(),
            ada_mm.clone(),
            bob_mm.clone(),
            carol_mm.clone(),
        ];
        fake.rooms.insert(
            "!room:example.org".to_string(),
            vec![
                (
                    "@oneuptime:example.org".to_string(),
                    "OneUptime".to_string(),
                ),
                ("@ada:example.org".to_string(), "Ada".to_string()),
                ("@stranger:example.org".to_string(), String::new()),
            ],
        );
    }
    let seen: Seen = Arc::default();
    let (fake, calls) = (Arc::clone(&servers), Arc::clone(&seen));
    let address = serve(Router::new().fallback(any(
        move |method: Method, uri: axum::http::Uri, body: Bytes| {
            let (fake, calls) = (Arc::clone(&fake), Arc::clone(&calls));
            async move {
                let sent = sent_body(&body);
                // The ids in a path are as the client encoded them: `!`, `:` and `@` read back.
                let path = uri
                    .path()
                    .replace("%21", "!")
                    .replace("%3A", ":")
                    .replace("%40", "@");
                calls
                    .lock()
                    .push((format!("{method} {path}"), sent.clone()));
                let (status, answer) =
                    fake.lock()
                        .answer(&method, &path, uri.query().unwrap_or_default(), &sent);
                (status, Json(answer))
            }
        },
    )))
    .await?;
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let team_id = mattermost_id('t');
    connect_project(
        &service,
        project,
        "Mattermost",
        &team_id,
        &json!({ "serverUrl": address, "accessToken": "mm-token", "teamId": team_id, "botUserId": bot }).to_string(),
        json!({ "serverUrl": address, "teamId": team_id, "teamName": "ops", "botUserId": bot }),
    )
    .await?;
    connect_project(
        &service,
        project,
        "Matrix",
        &address,
        &json!({ "homeserverUrl": address, "accessToken": "mx-token", "botUserId": "@oneuptime:example.org" }).to_string(),
        json!({ "homeserverUrl": address, "botUserId": "@oneuptime:example.org", "webClientUrl": "https://app.element.io" }),
    )
    .await?;
    let router = common::router(members_state(&pool, &service, &address));
    let incident = insert_incident(
        &pool,
        project,
        Some(json!([
            { "workspaceType": "Mattermost", "id": private_channel, "name": "inc-42", "teamId": team_id },
            { "workspaceType": "Mattermost", "id": public_channel, "name": "inc-42-ops", "teamId": team_id },
            { "workspaceType": "Mattermost", "id": "not-a-mattermost-id", "name": "inc-40" },
            { "workspaceType": "Matrix", "id": "!room:example.org", "name": "" }
        ])),
    )
    .await?;
    let owner = user_headers(leak(ada.to_string()), leak(project.to_string()));
    let add = |body: Value| {
        let (router, owner) = (router.clone(), owner.clone());
        async move {
            answer(
                &send_json(
                    &router,
                    Method::POST,
                    &format!("/api/workspace-channel-members/incident/{incident}/add"),
                    &owner,
                    &body,
                )
                .await?,
            )
        }
    };

    let response = send(
        &router,
        Method::GET,
        &format!("/api/workspace-channel-members/incident/{incident}"),
        &owner,
        None,
    )
    .await?;
    let (status, body) = answer(&response)?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let channels = body["channels"].as_array().cloned().unwrap_or_default();
    assert_eq!(channels.len(), 4, "{body}");
    // The private channel: Ada by her connected account and OneUptime's name, Bob by his address;
    // the bot, another bot and a deactivated account are nobody.
    assert_eq!(
        channels[0],
        json!({
            "channelId": private_channel,
            "workspaceType": "Mattermost",
            "name": "inc-42",
            "url": format!("{address}/ops/channels/inc-42"),
            "isPrivate": true,
            "state": "members",
            "people": [
                { "key": ada_mm, "name": "Ada Lovelace", "userId": ada.to_string(), "isViewer": true },
                { "key": bob_mm, "name": "Bob Jones", "userId": bob.to_string() }
            ],
            "peopleCount": 2,
            "viewer": "in"
        })
    );
    // The bot left the public channel: out of sight, and it does not join because somebody looked.
    assert_eq!(channels[1]["state"], json!("unreachable"), "{body}");
    assert_eq!(channels[2]["state"], json!("unreachable"), "{body}");
    // The Matrix room: named as the homeserver names it, linked on the project's web client.
    assert_eq!(
        channels[3],
        json!({
            "channelId": "!room:example.org",
            "workspaceType": "Matrix",
            "name": "Incident 42 room",
            "url": "https://app.element.io/#/room/!room%3Aexample.org",
            "isPrivate": null,
            "state": "members",
            "people": [
                { "key": "@ada:example.org", "name": "Ada Lovelace", "userId": ada.to_string(), "isViewer": true },
                { "key": "@stranger:example.org", "name": "stranger" }
            ],
            "peopleCount": 2,
            "viewer": "in"
        })
    );
    assert!(
        !seen.lock().iter().any(|(call, _)| call.starts_with("POST")),
        "a look joins nothing"
    );

    // Adding to the public channel: the bot joins it first, then adds Carol, found by her
    // address; Dan is outside the team; Bob is in it already.
    seen.lock().clear();
    let (status, body) = add(json!({ "channelId": public_channel, "userIds": [carol.to_string(), dan.to_string(), bob.to_string()] })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "results": [
            { "userId": carol.to_string(), "name": "Carol Lee", "outcome": "added" },
            { "userId": dan.to_string(), "name": "Dan Brown", "outcome": "not-in-team" },
            { "userId": bob.to_string(), "name": "Bob Jones", "outcome": "already-in" }
        ] })
    );
    let posted: Vec<(String, Value)> = seen
        .lock()
        .iter()
        .filter(|(call, _)| call.starts_with("POST"))
        .map(|(call, sent)| (call.clone(), sent["user_id"].clone()))
        .collect();
    let members_path = format!("POST /api/v4/channels/{public_channel}/members");
    assert_eq!(
        posted,
        vec![
            (members_path.clone(), json!(bot)),
            (members_path.clone(), json!(carol_mm)),
            (members_path, json!(dan_mm)),
        ]
    );
    let feed = channel_feed(&pool, incident).await?;
    assert_eq!(feed.len(), 1, "{feed:?}");
    assert!(
        feed[0].0.starts_with("👥 Added **[Carol Lee]("),
        "{}",
        feed[0].0
    );
    assert!(
        feed[0].0.ends_with(&format!(
            " to the Mattermost channel [inc-42-ops]({address}/ops/channels/inc-42-ops)."
        )),
        "{}",
        feed[0].0
    );

    // Matrix: Carol by the account she connected; Bob connected none and is not found.
    let (status, body) = add(json!({ "channelId": "!room:example.org", "userIds": [carol.to_string(), bob.to_string()] })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    assert_eq!(
        body,
        json!({ "results": [
            { "userId": carol.to_string(), "name": "Carol Lee", "outcome": "added" },
            { "userId": bob.to_string(), "name": "Bob Jones", "outcome": "not-found" }
        ] })
    );
    let invited: Vec<Invitation> = invitations(&pool, incident).await?;
    assert_eq!(
        invited,
        vec![
            (
                Some(carol),
                public_channel.clone(),
                "Success".to_string(),
                "User was invited to channel \"inc-42-ops\"".to_string()
            ),
            (
                Some(carol),
                "!room:example.org".to_string(),
                "Success".to_string(),
                "User was invited to channel \"\"".to_string()
            ),
        ]
    );

    // A channel id of the wrong shape: nothing is asked with it.
    seen.lock().clear();
    assert_eq!(
        add(json!({ "channelId": "not-a-mattermost-id", "userIds": [carol.to_string()] })).await?,
        (
            StatusCode::OK,
            json!({ "channelState": "unreachable", "results": [] })
        )
    );
    assert!(seen.lock().is_empty());
    Ok(())
}
