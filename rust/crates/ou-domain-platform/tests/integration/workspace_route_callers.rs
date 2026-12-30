//! The Slack, Microsoft Teams and Matrix routes of the Dashboard ask of
//! their caller what Node's asked before their work
//! (`CommonAPI.assertAuthenticatedProjectMember`, `assertPermittedInProject`
//! of `WorkspaceOAuthState.MANAGE_CONNECTION_PERMISSIONS`,
//! `TestSendAccess.assertMaySendTest`): each answers only the people of the
//! project the request names, the routes that connect or change the
//! project's workspace only those who may manage its connections, and the
//! test sends only those who may create a notification rule.
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send_json, user_headers, HttpResponse,
    TestResult,
};
use axum::http::{Method, StatusCode};
use serde_json::{json, Value};
use uuid::Uuid;

/// `CommonAPI.assertAuthenticatedProjectMember` of someone not of the project.
const NOT_AUTHORIZED_FOR_PROJECT: &str = "You are not authorized to access this project's data.";

/// `UserMiddleware.AUTHENTICATION_REQUIRED_MESSAGE`.
const AUTHENTICATION_REQUIRED: &str =
    "Authentication required. Please sign in to access this resource.";

/// `TestSendAccess.TEST_NOTIFICATION_PERMISSION_MESSAGE`.
const TEST_NOTIFICATION_REFUSED: &str =
    "You do not have permission to send test notifications in this project.";

/// The routes any person of the project may call.
const OF_A_MEMBER: &[(&str, &str)] = &[
    ("GET", "/api/slack/sign-in-url"),
    ("GET", "/api/slack/workspaces"),
    ("GET", "/api/slack/channels"),
    ("GET", "/api/slack/get-all-channels"),
    ("GET", "/api/microsoft-teams/sign-in-url"),
    ("GET", "/api/microsoft-teams/teams"),
    ("POST", "/api/microsoft-teams/refresh-teams"),
    ("GET", "/api/microsoft-teams/channels?teamId=a-team"),
    ("GET", "/api/microsoft-teams/chats"),
    ("POST", "/api/microsoft-teams/chats/refresh"),
    ("POST", "/api/matrix/sign-in-link"),
];

/// The routes that connect the project to a workspace or change its
/// connection, and what each refuses a member who may not with.
const MANAGING: &[(&str, &str, &str)] = &[
    (
        "GET",
        "/api/slack/install-url",
        "You do not have permission to connect this project to Slack.",
    ),
    (
        "PUT",
        "/api/slack/channel-cache",
        "You do not have permission to edit this project's Slack channels.",
    ),
    (
        "PUT",
        "/api/slack/default-workspace",
        "You do not have permission to change this project's Slack settings.",
    ),
    (
        "GET",
        "/api/microsoft-teams/admin-consent",
        "You do not have permission to connect this project to Microsoft Teams.",
    ),
    (
        "POST",
        "/api/matrix/test",
        "You do not have permission to connect this project to Matrix. Ask a Project Admin to connect it.",
    ),
    (
        "POST",
        "/api/matrix/connect",
        "You do not have permission to connect this project to Matrix. Ask a Project Admin to connect it.",
    ),
];

/// The routes that send a test to a channel or a chat.
const TEST_SENDS: &[(&str, &str)] = &[
    ("POST", "/api/slack/channels/test"),
    ("POST", "/api/microsoft-teams/channels/test"),
    ("POST", "/api/microsoft-teams/chats/test"),
    ("POST", "/api/mattermost/channels/test"),
];

fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn method(name: &str) -> TestResult<Method> {
    Ok(Method::from_bytes(name.as_bytes())?)
}

async fn ask(
    router: &axum::Router,
    (verb, uri): (&str, &str),
    headers: &[(&str, &str)],
) -> TestResult<HttpResponse> {
    send_json(router, method(verb)?, uri, headers, &json!({})).await
}

/// The refusal a route sends itself (`Response.sendErrorResponse`).
fn refused(response: &HttpResponse) -> TestResult<(StatusCode, Value)> {
    let message = response.json()?.get("message").cloned().unwrap_or_default();
    Ok((response.status, message))
}

fn every_route() -> Vec<(&'static str, &'static str)> {
    OF_A_MEMBER
        .iter()
        .copied()
        .chain(MANAGING.iter().map(|&(verb, uri, _)| (verb, uri)))
        .chain(TEST_SENDS.iter().copied())
        .collect()
}

#[tokio::test]
async fn someone_not_of_the_project_is_refused_at_every_workspace_route() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let project = leak(Uuid::new_v4().to_string());
    let outsider = outsider_headers(leak(Uuid::new_v4().to_string()), project);
    let api_key = api_key_headers(project);
    for route in every_route() {
        assert_eq!(
            refused(&ask(&router, route, &outsider).await?)?,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!(NOT_AUTHORIZED_FOR_PROJECT)
            ),
            "{route:?}, someone signed in who is not of the project"
        );
        // An API key is no person of the project (`assertAuthenticatedProjectMember`).
        assert_eq!(
            refused(&ask(&router, route, &api_key).await?)?,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!(NOT_AUTHORIZED_FOR_PROJECT)
            ),
            "{route:?}, the project's API key"
        );
        assert_eq!(
            refused(&ask(&router, route, &[("tenantid", project)]).await?)?,
            (StatusCode::UNAUTHORIZED, json!(AUTHENTICATION_REQUIRED)),
            "{route:?}, no one"
        );
    }
    Ok(())
}

#[tokio::test]
async fn only_those_who_may_manage_the_connection_connect_or_change_it() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let project = leak(Uuid::new_v4().to_string());
    let roleless = member_headers(leak(Uuid::new_v4().to_string()), project, "");
    let member = member_headers(leak(Uuid::new_v4().to_string()), project, "ProjectMember");
    for &(verb, uri, refusal) in MANAGING {
        assert_eq!(
            refused(&ask(&router, (verb, uri), &roleless).await?)?,
            (StatusCode::UNPROCESSABLE_ENTITY, json!(refusal)),
            "{verb} {uri}, a member without a role"
        );
        // A Project Member may: the route goes on to its work.
        let answer = refused(&ask(&router, (verb, uri), &member).await?)?;
        assert_ne!(answer.1, json!(refusal), "{verb} {uri}, a Project Member");
        assert_ne!(
            answer.1,
            json!(NOT_AUTHORIZED_FOR_PROJECT),
            "{verb} {uri}, a Project Member"
        );
    }
    // Any person of the project reads its workspaces and signs in.
    for &route in OF_A_MEMBER {
        let answer = refused(&ask(&router, route, &roleless).await?)?;
        assert_ne!(
            answer,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!(NOT_AUTHORIZED_FOR_PROJECT)
            ),
            "{route:?}, a member without a role"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_test_send_asks_for_the_notification_rules_create_permission() -> TestResult {
    let (state, _) = common::platform();
    let router = common::router(state);
    let project = leak(Uuid::new_v4().to_string());
    let roleless = member_headers(leak(Uuid::new_v4().to_string()), project, "");
    let owner = user_headers(leak(Uuid::new_v4().to_string()), project);
    for &route in TEST_SENDS {
        assert_eq!(
            refused(&ask(&router, route, &roleless).await?)?,
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!(TEST_NOTIFICATION_REFUSED)
            ),
            "{route:?}, a member without a role"
        );
        let answer = refused(&ask(&router, route, &owner).await?)?;
        assert_ne!(
            answer.1,
            json!(TEST_NOTIFICATION_REFUSED),
            "{route:?}, the project's owner"
        );
    }
    Ok(())
}
