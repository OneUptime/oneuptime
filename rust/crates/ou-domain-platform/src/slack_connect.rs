//! Connecting a project to Slack, and a person to their Slack account, as
//! Node's `SlackAPI` connected them, with the server's Slack app
//! (`SLACK_APP_CLIENT_ID`, `SLACK_APP_CLIENT_SECRET`):
//!
//! - `GET /slack/app-manifest`: the app's manifest
//!   (`Docs/releasing/slack-app-manifest.json`, which this crate keeps as
//!   `slack_app_manifest.json`), with this server's address;
//! - `GET /slack/install-url` and `/slack/auth/{projectId}/{userId}`:
//!   installing the app into a workspace, with the manifest's scopes, connects
//!   the project to the workspace Slack names, and links the Slack account of
//!   who installed it;
//! - `GET /slack/sign-in-url` and `/slack/auth/{projectId}/{userId}/user`:
//!   "sign in with Slack" is OpenID Connect, and links the account the ID
//!   token names when it is of the project's Slack.
//!
//! The ids in a callback's path are there only because Slack matches redirect
//! addresses by prefix: the callback trusts the single-use state it spends,
//! and refuses a path that does not agree with it.

use std::collections::HashMap;
use std::sync::Arc;

use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use chrono::{SecondsFormat, Utc};
use ou_config::EnvSource;
use ou_crypto::encrypt as encrypt_secret;
use ou_db_pg::PgService;
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::chat_members::{ChatMember, ChatRefusal, TRY_AGAIN_MESSAGE};
use ou_notifications::chat_record_moves::RecordMoved;
use ou_notifications::connect_requests::WorkspacePendingAction;
use ou_notifications::installation_brand;
use ou_notifications::slack::SlackClient;
use ou_notifications::slack_home::{refresh_after_connect, SlackHomeRefreshContext};
use ou_notifications::slack_reaction_notes::SlackReactionNotes;
use ou_notifications::workspace_app_health::{is_slack_client_error, SlackExchangeOutcome};
use ou_notifications::workspace_app_outcomes;
use ou_notifications::workspace_user_groups::organization::{self, OrganizationWorkspace};
use ou_runtime::requests::answer_unexplained;
use ou_wire::ErrorField;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::connect_callback::{
    answer_refusal, authorization_answer, caller_ids, could_not_finish, refused, save_person_link,
    started_by_is_member, started_by_may_manage, Refusal,
};
use crate::dashboards_integrations::{
    dashboard_pg_service, decrypt_platform_secret, json_error_response, pinned_json_call,
    platform_origin,
};
use crate::oauth_state::{
    self, ConnectCallbackError, ConnectProvider, ConnectRequestOutcome, ConnectStartPage,
    WorkspaceOAuthFlow, WorkspaceOAuthStateRecord, CONNECT_REQUEST_OUTCOME_QUERY_PARAM,
    CONNECT_REQUEST_QUERY_PARAM, CONNECT_REQUEST_SLACK_CHANNEL_QUERY_PARAM,
    CONNECT_REQUEST_SLACK_TEAM_QUERY_PARAM,
};
use crate::state::PlatformDomainState;
use crate::tool_import::support::encode_component;
use crate::RequestHeaders;

/// The app's manifest, as `Docs/releasing/slack-app-manifest.json` writes it
/// (the `slack_connect` tests keep the two the same).
pub const APP_MANIFEST: &str = include_str!("slack_app_manifest.json");

/// Where the manifest puts the server's address.
const SERVER_URL_PLACEHOLDER: &str = "{{SERVER_URL}}";

/// Where the browser installs the app.
const INSTALL_AUTHORIZE_URL: &str = "https://slack.com/oauth/v2/authorize";

/// Where the browser signs in with Slack.
const SIGN_IN_AUTHORIZE_URL: &str = "https://slack.com/openid/connect/authorize";

/// What "sign in with Slack" asks for.
const SIGN_IN_SCOPES: &str = "openid profile email";

/// Slack's Web API.
const SLACK_API_ORIGIN: &str = "https://slack.com/api";

/// `SlackAPI.CONNECT_PERMISSION_MESSAGE`.
pub const SLACK_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to connect this project to Slack.";

/// `SlackAPI.CONNECT_REQUEST_GONE_MESSAGE`.
pub const CONNECT_REQUEST_GONE_MESSAGE: &str =
    "This Connect button has expired or was already used. Press the button in Slack again.";

/// What a route that needs the app's client ID answers without it.
const CLIENT_ID_NOT_SET: &str = "Slack App Client ID is not set";

/// The workspace type a Slack connection is stored as.
const SLACK: &str = "Slack";

/// The server's Slack app, and where Slack's Web API is.
#[derive(Debug, Clone)]
pub struct SlackConnectApp {
    /// `SLACK_APP_CLIENT_ID`.
    pub client_id: Option<String>,
    /// `SLACK_APP_CLIENT_SECRET`.
    pub client_secret: Option<String>,
    /// Where the tokens are asked for: Slack's Web API, or a test's.
    pub api_origin: String,
    /// What the requests to Slack may reach.
    pub ssrf_policy: SsrfPolicy,
}

impl Default for SlackConnectApp {
    fn default() -> Self {
        Self {
            client_id: None,
            client_secret: None,
            api_origin: SLACK_API_ORIGIN.to_owned(),
            ssrf_policy: SsrfPolicy::default(),
        }
    }
}

impl SlackConnectApp {
    /// The app `env` sets up, by the names the settings give it
    /// (`Scripts/Settings/Config/Settings/Integrations.ts`).
    pub fn from_env(env: &EnvSource) -> Self {
        let read = |name: &str| {
            env.get(name)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        Self {
            client_id: read("SLACK_APP_CLIENT_ID"),
            client_secret: read("SLACK_APP_CLIENT_SECRET"),
            ..Self::default()
        }
    }

    /// The client ID and secret, which a connection cannot be finished
    /// without (`getAppCredentials`).
    fn credentials(&self) -> Result<(&str, &str), Refusal> {
        match (self.client_id.as_deref(), self.client_secret.as_deref()) {
            (Some(id), Some(secret)) => Ok((id, secret)),
            _ => Err(refused(
                ConnectCallbackError::NotConfigured,
                "SLACK_APP_CLIENT_ID or SLACK_APP_CLIENT_SECRET is not set.",
            )),
        }
    }

    fn api_url(&self, method: &str) -> String {
        format!("{}/{method}", self.api_origin.trim_end_matches('/'))
    }
}

// ---------------------------------------------------------------------------
// The manifest
// ---------------------------------------------------------------------------

/// The manifest, with `server_url` where the server's address goes.
pub fn app_manifest_for(server_url: &str) -> Value {
    serde_json::from_str(&APP_MANIFEST.replace(SERVER_URL_PLACEHOLDER, server_url))
        .unwrap_or(Value::Null)
}

/// The scopes the manifest asks Slack for: `"bot"` or `"user"`
/// (`oauth_config.scopes`).
pub fn manifest_scopes(kind: &str) -> Vec<String> {
    app_manifest_for("")
        .pointer(&format!("/oauth_config/scopes/{kind}"))
        .and_then(Value::as_array)
        .map(|scopes| {
            scopes
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// `GET /slack/app-manifest`: the manifest of this server's Slack app.
pub(crate) fn app_manifest(state: &PlatformDomainState) -> Response {
    Json(app_manifest_for(&platform_origin(state))).into_response()
}

// ---------------------------------------------------------------------------
// What an install's token answer says (`SlackOrganization.readInstallation`)
// ---------------------------------------------------------------------------

/// What a finished install was for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SlackInstallation {
    /// What the connection is stored under: the workspace's `T...`, or the
    /// organization's `E...`.
    pub workspace_project_id: String,
    /// Installed for a whole Slack Enterprise organization.
    pub is_enterprise_install: bool,
    /// The workspace's id and name, or the organization's for its
    /// installation.
    pub team_id: String,
    pub team_name: String,
    /// The Enterprise organization it is for, or the workspace is part of.
    pub enterprise: Option<(String, String)>,
}

/// A trimmed string, or empty for anything else (`textOf`).
fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_owned()
}

/// What `oauth.v2.access` says an install was for: a workspace's names its
/// team, and its organization when it is part of one; a whole
/// organization's names the organization, with no team. None when it names
/// neither.
pub fn read_installation(answer: &Value) -> Option<SlackInstallation> {
    let team = answer.get("team").filter(|team| team.is_object());
    let enterprise = answer.get("enterprise").filter(|it| it.is_object());
    let team_id = text_of(team.and_then(|team| team.get("id")));
    let team_name = text_of(team.and_then(|team| team.get("name")));
    let enterprise_id = text_of(enterprise.and_then(|it| it.get("id")));
    let enterprise_name = text_of(enterprise.and_then(|it| it.get("name")));
    let is_enterprise_install =
        matches!(answer.get("is_enterprise_install"), Some(Value::Bool(true)))
            || answer.get("is_enterprise_install").and_then(Value::as_str) == Some("true");
    let enterprise = (!enterprise_id.is_empty()).then(|| (enterprise_id.clone(), enterprise_name));
    if is_enterprise_install && !enterprise_id.is_empty() {
        let (id, name) = enterprise.clone().unwrap_or_default();
        return Some(SlackInstallation {
            workspace_project_id: id.clone(),
            is_enterprise_install: true,
            team_id: id,
            team_name: name,
            enterprise,
        });
    }
    (!team_id.is_empty()).then(|| SlackInstallation {
        workspace_project_id: team_id.clone(),
        is_enterprise_install: false,
        team_id,
        team_name,
        enterprise,
    })
}

// ---------------------------------------------------------------------------
// The project's connection (`WorkspaceProjectAuthTokenService`)
// ---------------------------------------------------------------------------

/// The project's Slack connection: its row, what it is stored under, its
/// decrypted bot token, and its misc data.
#[derive(Debug, Clone)]
struct ProjectConnection {
    id: Uuid,
    workspace_project_id: String,
    auth_token: String,
    misc_data: Value,
}

async fn project_connection(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
) -> Result<Option<ProjectConnection>, sqlx::Error> {
    let row = sqlx::query(
        r#"SELECT "_id", "workspaceProjectId", "authToken", "miscData" FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let raw_token: Option<String> = row.try_get("authToken")?;
    Ok(Some(ProjectConnection {
        id: row.try_get("_id")?,
        workspace_project_id: row
            .try_get::<Option<String>, _>("workspaceProjectId")?
            .unwrap_or_default(),
        auth_token: raw_token
            .filter(|token| !token.trim().is_empty())
            .map(|token| decrypt_platform_secret(state, &token))
            .unwrap_or_default(),
        misc_data: row
            .try_get::<Option<Value>, _>("miscData")?
            .unwrap_or_else(|| json!({})),
    }))
}

fn slack_client_for_state(state: &PlatformDomainState) -> SlackClient {
    let origin = state.slack_connect.api_origin.as_str();
    SlackClient::new(origin, origin.starts_with("https://slack.com/"))
}

/// Saves the message that somebody pinned in Slack, or reacted to, before their account was
/// connected, as the member it is connected to now.
pub(crate) async fn save_pending_note(
    state: &PlatformDomainState,
    pool: &PgPool,
    service: &PgService,
    member: &ChatMember,
    action: &WorkspacePendingAction,
) -> Result<RecordMoved, ChatRefusal> {
    let connection = project_connection(state, pool, member.project_id).await;
    let connection = connection.map_err(|error| {
        tracing::warn!(%error, "Could not read a project's Slack connection to save a note.");
        ChatRefusal::Unavailable(TRY_AGAIN_MESSAGE.to_owned())
    })?;
    let bot_token = connection.map(|connection| connection.auth_token);
    let notes = SlackReactionNotes {
        pool,
        service,
        slack: &slack_client_for_state(state),
        bot_token: &bot_token.unwrap_or_default(),
        base_url: &platform_origin(state),
        product_name: ONEUPTIME_PRODUCT_NAME,
        approvals: state.public_note_approvals.as_deref(),
        claims: Some(state.oauth_state_cache.as_ref()),
    };
    notes.finish(member, action).await
}

/// Whether a project connected to `existing` may move to `installation`
/// without being disconnected first (`SlackOrganization.isSameOrganization`):
/// moving from a whole Enterprise organization to one of its workspaces, or
/// from one workspace to its whole Enterprise organization (confirmed via
/// `miscData.enterpriseId`, the organization's listed workspaces, or `auth.test`
/// on the old connection's token).
async fn is_same_organization(
    existing: &ProjectConnection,
    installation: &SlackInstallation,
    listed_workspaces: &[OrganizationWorkspace],
    slack: &SlackClient,
) -> bool {
    let existing_id = existing.workspace_project_id.trim();
    let Some((enterprise_id, _)) = &installation.enterprise else {
        return false;
    };
    if existing_id.is_empty() || enterprise_id.is_empty() {
        return false;
    }
    if existing_id == installation.workspace_project_id {
        return true;
    }
    if organization::is_organization(&existing.misc_data) || existing_id.starts_with('E') {
        return existing_id == enterprise_id;
    }
    if !installation.is_enterprise_install {
        return false;
    }
    if text_of(existing.misc_data.get("enterpriseId")) == *enterprise_id {
        return true;
    }
    if listed_workspaces
        .iter()
        .any(|workspace| workspace.id == existing_id)
    {
        return true;
    }
    if existing.auth_token.trim().is_empty() {
        return false;
    }
    match slack.auth_test(&existing.auth_token).await {
        Ok(body) => {
            text_of(body.get("team_id")) == existing_id
                && text_of(body.get("enterprise_id")) == *enterprise_id
        }
        Err(error) => {
            tracing::debug!(
                error = %error,
                "Slack did not say which organization a workspace connection is in."
            );
            false
        }
    }
}

/// What an installation is stored as, and the workspace/organization it
/// replaces (`SlackAPI.getInstalledConnection`):
///
/// - one workspace: its id and name, the bot, and its Enterprise organization
///   when it is part of one;
/// - a whole Enterprise organization: its id and name, `isEnterpriseInstall: true`,
///   the workspaces Slack lists OneUptime as added to (`auth.teams.list`), and the
///   default workspace. Re-installing the same organization keeps its default
///   workspace, `channelCache`, and `removedWorkspaces`; moving up from one
///   workspace of the same organization keeps that workspace as the default and
///   stamps its `teamId` onto cached channels.
async fn installed_connection(
    installation: &SlackInstallation,
    bot_token: &str,
    bot_user_id: &str,
    existing: Option<&ProjectConnection>,
    slack: &SlackClient,
) -> (Value, Option<String>) {
    let mut misc_data = Map::new();
    misc_data.insert("teamId".into(), json!(installation.team_id));
    misc_data.insert("teamName".into(), json!(installation.team_name));
    misc_data.insert("botUserId".into(), json!(bot_user_id));
    if let Some((id, name)) = &installation.enterprise {
        misc_data.insert("enterpriseId".into(), json!(id));
        misc_data.insert("enterpriseName".into(), json!(name));
    }

    let mut listed_workspaces: Vec<OrganizationWorkspace> = Vec::new();
    let mut listed_ok = false;
    if installation.is_enterprise_install {
        misc_data.insert("isEnterpriseInstall".into(), Value::Bool(true));
        match slack.auth_teams_list(bot_token).await {
            Ok(pairs) => {
                listed_ok = true;
                listed_workspaces = pairs
                    .into_iter()
                    .map(|(id, name)| OrganizationWorkspace { id, name })
                    .collect();
                let serialized: Vec<Value> = listed_workspaces
                    .iter()
                    .map(|w| json!({ "id": w.id, "name": w.name }))
                    .collect();
                misc_data.insert("workspaces".into(), Value::Array(serialized));
                misc_data.insert(
                    "workspacesReadAt".into(),
                    Value::String(Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            Err(error) => {
                tracing::debug!(
                    error = %error,
                    "Slack did not list the workspaces of an organization's installation yet."
                );
            }
        }
        if let Some(first_workspace_id) =
            organization::pick_default_workspace_id(&listed_workspaces, "")
        {
            misc_data.insert("defaultWorkspaceId".into(), json!(first_workspace_id));
        }
    }

    let Some(existing) = existing.filter(|existing| !existing.workspace_project_id.is_empty())
    else {
        return (Value::Object(misc_data), None);
    };

    // The same workspace or organization installed again: for an organization, keep its
    // chosen default, channelCache, and removedWorkspaces.
    if existing.workspace_project_id == installation.workspace_project_id {
        if installation.is_enterprise_install {
            let existing_default = text_of(existing.misc_data.get("defaultWorkspaceId"));
            if !existing_default.is_empty() {
                misc_data.insert("defaultWorkspaceId".into(), json!(existing_default));
            }
            if let Some(channel_cache) = existing
                .misc_data
                .get("channelCache")
                .filter(|v| v.is_object())
            {
                misc_data.insert("channelCache".into(), channel_cache.clone());
            }
            if let Some(before) =
                organization::read_connection(&existing.misc_data, &existing.workspace_project_id)
            {
                let now_list = if listed_ok {
                    listed_workspaces.as_slice()
                } else {
                    before.workspaces.as_slice()
                };
                let removed = organization::get_removed_workspaces(
                    &before.workspaces,
                    &before.removed_workspaces,
                    now_list,
                );
                if !removed.is_empty() {
                    let serialized: Vec<Value> = removed
                        .iter()
                        .map(|w| json!({ "id": w.id, "name": w.name }))
                        .collect();
                    misc_data.insert("removedWorkspaces".into(), Value::Array(serialized));
                }
            }
        }
        return (Value::Object(misc_data), None);
    }

    if !is_same_organization(existing, installation, &listed_workspaces, slack).await {
        return (Value::Object(misc_data), None);
    }

    if installation.is_enterprise_install {
        // The workspace it was connected to stays the default its channels are created in.
        misc_data.insert(
            "defaultWorkspaceId".into(),
            json!(existing.workspace_project_id),
        );
        if let Some(cache) = existing
            .misc_data
            .get("channelCache")
            .and_then(Value::as_object)
        {
            let mut stamped = Map::new();
            for (name, entry) in cache {
                if let Some(mut entry_obj) = entry.as_object().cloned() {
                    let has_team = entry_obj
                        .get("teamId")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .is_some_and(|s| !s.is_empty());
                    if !has_team {
                        entry_obj.insert("teamId".into(), json!(existing.workspace_project_id));
                    }
                    stamped.insert(name.clone(), Value::Object(entry_obj));
                }
            }
            misc_data.insert("channelCache".into(), Value::Object(stamped));
        }
    }

    (
        Value::Object(misc_data),
        Some(existing.workspace_project_id.clone()),
    )
}

/// `refreshAuthToken` of a project connected again (`isConnecting`): the
/// project's one connection, created or updated, with what Slack refused
/// before forgotten. A project connected to another workspace - other than
/// the one this connection replaces - is never moved.
async fn save_project_connection(
    pool: &PgPool,
    project: Uuid,
    existing: Option<&ProjectConnection>,
    workspace_project_id: &str,
    encrypted_token: &str,
    misc_data: &Value,
    replaces: Option<&str>,
) -> Result<(), Refusal> {
    match existing {
        Some(connection) => {
            let connected_to = connection.workspace_project_id.as_str();
            if !connected_to.is_empty()
                && connected_to != workspace_project_id
                && Some(connected_to) != replaces
            {
                tracing::error!(
                    project_id = %project,
                    "Refusing to repoint Slack for project {project} from workspace {connected_to} to {workspace_project_id}."
                );
                return Err(could_not_finish(
                    "This OneUptime project is already connected to a different Slack workspace. Disconnect the existing Slack connection in Project Settings before connecting a new one.",
                ));
            }
            if let Some(replaced) = replaces {
                tracing::info!(
                    project_id = %project,
                    "Slack connection of project {project} moves from {replaced} to {workspace_project_id}, of the same Enterprise organization."
                );
            }
            sqlx::query(
                r#"UPDATE "WorkspaceProjectAuthToken"
                   SET "authToken" = $2, "authTokenExpiresAt" = NULL, "workspaceProjectId" = $3,
                       "miscData" = $4, "brokenSince" = NULL, "brokenReason" = NULL,
                       "updatedAt" = NOW(), "version" = "version" + 1
                   WHERE "_id" = $1"#,
            )
            .bind(connection.id)
            .bind(encrypted_token)
            .bind(workspace_project_id)
            .bind(misc_data)
            .execute(pool)
            .await
            .map_err(|err| could_not_finish(err.to_string()))?;
        }
        None => {
            sqlx::query(
                r#"INSERT INTO "WorkspaceProjectAuthToken" (
                       "_id", "createdAt", "updatedAt", "version", "projectId", "workspaceType",
                       "workspaceProjectId", "authToken", "miscData", "createdByActorType"
                   ) VALUES ($1, NOW(), NOW(), 1, $2, 'Slack', $3, $4, $5, 'System')"#,
            )
            .bind(Uuid::new_v4())
            .bind(project)
            .bind(workspace_project_id)
            .bind(encrypted_token)
            .bind(misc_data)
            .execute(pool)
            .await
            .map_err(|err| could_not_finish(err.to_string()))?;
        }
    }
    Ok(())
}

/// Whether the Slack account a sign-in names is one of the project's Slack
/// (`SlackAPI.isAccountOfConnection`): of its workspace, or - for a project
/// connected to a whole Slack Enterprise organization - of the organization,
/// which the ID token can say, or of one of the workspaces OneUptime was
/// added to, refreshed from Slack once when it is not among those stored.
async fn is_account_of_connection(
    pool: &PgPool,
    slack: &SlackClient,
    project: Uuid,
    connection: &ProjectConnection,
    team_id: &str,
    enterprise_id: &str,
) -> bool {
    let team_id = team_id.trim();
    if team_id.is_empty() {
        return false;
    }
    if connection.workspace_project_id == team_id {
        return true;
    }
    let Some(organization) =
        organization::read_connection(&connection.misc_data, &connection.workspace_project_id)
    else {
        return false;
    };
    if !enterprise_id.is_empty() && enterprise_id == organization.enterprise_id {
        return true;
    }
    if organization
        .workspaces
        .iter()
        .any(|workspace| workspace.id == team_id)
    {
        return true;
    }
    // Added to a workspace since Slack listed them: asked again, once.
    organization::get_of_connection(
        pool,
        slack,
        project,
        &connection.workspace_project_id,
        &connection.auth_token,
        &connection.misc_data,
        true,
    )
    .await
    .is_some_and(|refreshed| {
        refreshed
            .workspaces
            .iter()
            .any(|workspace| workspace.id == team_id)
    })
}

// ---------------------------------------------------------------------------
// Requests to Slack
// ---------------------------------------------------------------------------

/// A form posted to one of Slack's token endpoints; its answer, once Slack
/// answered with a token (`getTokenResponseBody`). What Slack said goes to
/// the log, never to the browser. A client ID or secret Slack does not take
/// is the app's, not this person's: OneUptime Health says so (#12944).
async fn token_request(
    app: &SlackConnectApp,
    method: &str,
    form: &[(&str, &str)],
) -> Result<Value, Refusal> {
    // Made and dropped before the request: the serializer is not `Send`.
    let body = {
        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        for (name, value) in form {
            serializer.append_pair(name, value);
        }
        serializer.finish()
    };
    let (status, answer) = pinned_json_call(
        &app.ssrf_policy,
        "Slack address",
        Method::POST,
        &app.api_url(method),
        None,
        Some("application/x-www-form-urlencoded"),
        Some(body.into()),
    )
    .await
    .map_err(|err| could_not_finish(format!("Slack did not answer {method}: {err}")))?;
    if !status.is_success() {
        return Err(could_not_finish(format!(
            "Slack answered the token request with HTTP {}.",
            status.as_u16()
        )));
    }
    if answer.get("ok") != Some(&Value::Bool(true)) {
        let error = answer
            .get("error")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        if is_slack_client_error(&error) {
            let _ = workspace_app_outcomes::slack_exchange(SlackExchangeOutcome::Refused(
                error.clone(),
            ));
        }
        return Err(could_not_finish(format!(
            "Slack refused the token request: {}.",
            if error.is_empty() {
                "no reason given"
            } else {
                &error
            }
        )));
    }
    let _ = workspace_app_outcomes::slack_exchange(SlackExchangeOutcome::Exchanged);
    Ok(answer)
}

/// The claims of the ID token Slack's token endpoint answered with
/// (`getIdTokenClaims`). Its signature is not checked, and need not be: it
/// came straight from Slack over TLS, in exchange for a code and this app's
/// client secret (OpenID Connect Core 3.1.3.7).
pub fn id_token_claims(id_token: Option<&Value>) -> Result<Map<String, Value>, Refusal> {
    id_token
        .and_then(Value::as_str)
        .and_then(|token| token.split('.').nth(1))
        .and_then(|payload| {
            // Either base64 alphabet, padded or not, as Node's `Buffer` reads it.
            let payload: String = payload
                .trim_end_matches('=')
                .chars()
                .map(|c| match c {
                    '+' => '-',
                    '/' => '_',
                    other => other,
                })
                .collect();
            URL_SAFE_NO_PAD.decode(payload).ok()
        })
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|claims| claims.as_object().cloned())
        .ok_or_else(|| could_not_finish("Slack returned no ID token that can be read."))
}

// ---------------------------------------------------------------------------
// Routes
// ---------------------------------------------------------------------------

/// Where Slack sends the browser back after an install: the project and
/// person stand in the path only because Slack matches redirect addresses by
/// prefix (`getInstallRedirectUri`).
fn install_redirect_uri(state: &PlatformDomainState, project_id: &str, user_id: &str) -> String {
    format!(
        "{}/api/slack/auth/{project_id}/{user_id}",
        platform_origin(state)
    )
}

/// Where "sign in with Slack" comes back (`getUserSignInRedirectUri`).
fn sign_in_redirect_uri(state: &PlatformDomainState, project_id: &str, user_id: &str) -> String {
    format!("{}/user", install_redirect_uri(state, project_id, user_id))
}

/// `GET /slack/install-url`: Slack's address to install the app into a
/// workspace for the project, with the manifest's scopes, for a member who
/// may manage the project's connections (the route's checks ran first).
pub(crate) async fn install_url(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(answer) => return answer,
    };
    let Some(client_id) = state.slack_connect.client_id.as_deref() else {
        return json_error_response(StatusCode::BAD_REQUEST, CLIENT_ID_NOT_SET);
    };
    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        WorkspaceOAuthFlow::SlackInstall,
        &project.to_string(),
        &user.to_string(),
        ConnectStartPage::from_query(query.get("from").map(String::as_str)),
        false,
        None,
    )
    .await
    {
        Ok(created) => created,
        Err(err) => return answer_unexplained(err, ErrorField::Message),
    };
    // The app asks for no user scopes: OneUptime acts with the bot's token,
    // and Slack names who installed it all the same (`authed_user.id`).
    let user_scopes = manifest_scopes("user");
    let mut url = format!(
        "{INSTALL_AUTHORIZE_URL}?scope={}",
        encode_component(&manifest_scopes("bot").join(","))
    );
    if !user_scopes.is_empty() {
        url.push_str(&format!(
            "&user_scope={}",
            encode_component(&user_scopes.join(","))
        ));
    }
    url.push_str(&format!(
        "&client_id={}&redirect_uri={}&state={}",
        encode_component(client_id),
        encode_component(&install_redirect_uri(
            state,
            &project.to_string(),
            &user.to_string()
        )),
        encode_component(&created.state)
    ));
    authorization_answer(&url, &created.set_cookie)
}

/// `GET /slack/sign-in-url`: Slack's OpenID Connect sign-in, for a person of
/// the project (the route's checks ran first).
pub(crate) async fn sign_in_url(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
) -> Response {
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(answer) => return answer,
    };
    let Some(client_id) = state.slack_connect.client_id.as_deref() else {
        return json_error_response(StatusCode::BAD_REQUEST, CLIENT_ID_NOT_SET);
    };
    // A sign-in started from a Connect button in Slack (`?connect=`) carries the
    // request token forward in OAuth state so the callback verifies the Slack
    // account matches and finishes the queued press.
    let payload = if let Some(raw_token) = query.get(CONNECT_REQUEST_QUERY_PARAM) {
        let valid = oauth_state::peek_connect_request(
            state.workspace_cache.as_ref(),
            state.config.now(),
            raw_token,
            SLACK,
            &project.to_string(),
        )
        .await;
        if valid.is_none() {
            return json_error_response(StatusCode::BAD_REQUEST, CONNECT_REQUEST_GONE_MESSAGE);
        }
        let mut map = Map::new();
        map.insert(
            "connectToken".to_owned(),
            Value::String(raw_token.trim().to_owned()),
        );
        Some(map)
    } else {
        None
    };
    let created = match oauth_state::create_oauth_state(
        state.oauth_state_cache.as_ref(),
        &state.config,
        headers,
        WorkspaceOAuthFlow::SlackUserSignIn,
        &project.to_string(),
        &user.to_string(),
        ConnectStartPage::from_query(query.get("from").map(String::as_str)),
        false,
        payload,
    )
    .await
    {
        Ok(created) => created,
        Err(err) => return answer_unexplained(err, ErrorField::Message),
    };
    let url = format!(
        "{SIGN_IN_AUTHORIZE_URL}?response_type=code&scope={}&client_id={}&redirect_uri={}&state={}",
        encode_component(SIGN_IN_SCOPES),
        encode_component(client_id),
        encode_component(&sign_in_redirect_uri(
            state,
            &project.to_string(),
            &user.to_string()
        )),
        encode_component(&created.state)
    );
    authorization_answer(&url, &created.set_cookie)
}

/// Spends the state Slack hands back, for `flow` only, and returns it when
/// the callback's path names the project and person it was issued for
/// (`consumeStateForCallback`).
async fn spend_state(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    query: &HashMap<String, String>,
    (project_id, user_id): (&str, &str),
    flow: WorkspaceOAuthFlow,
) -> Option<WorkspaceOAuthStateRecord> {
    let record = oauth_state::consume_oauth_state(
        state.oauth_state_cache.as_ref(),
        headers,
        query.get("state").map(String::as_str),
        &[flow],
        state.config.now(),
    )
    .await?;
    if record.project_id.eq_ignore_ascii_case(project_id)
        && record.user_id.eq_ignore_ascii_case(user_id)
    {
        return Some(record);
    }
    tracing::warn!(
        "Slack OAuth callback refused: the redirect path does not match the project and user the state was issued for."
    );
    None
}

/// The project and person a spent state names.
fn record_ids(record: &WorkspaceOAuthStateRecord) -> Result<(Uuid, Uuid), Refusal> {
    Ok((
        Uuid::parse_str(&record.project_id).map_err(|err| could_not_finish(err.to_string()))?,
        Uuid::parse_str(&record.user_id).map_err(|err| could_not_finish(err.to_string()))?,
    ))
}

/// The code Slack sent back, once neither the person nor Slack said no.
fn code_of(query: &HashMap<String, String>) -> Result<&str, Refusal> {
    if let Some(error) = oauth_state::provider_error_from_query(query) {
        return Err(refused(error, "Slack answered with an error."));
    }
    query
        .get("code")
        .map(String::as_str)
        .filter(|code| !code.is_empty())
        .ok_or_else(|| could_not_finish("Slack sent no authorization code back."))
}

/// A token kept encrypted, or nothing when there is none.
fn kept_token(state: &PlatformDomainState, token: &str) -> String {
    if token.is_empty() {
        String::new()
    } else {
        encrypt_secret(token, &state.config.encryption_secret)
    }
}

/// `GET /slack/auth/{projectId}/{userId}`: where Slack sends the browser back
/// once the app is installed, answered on the page the install started from.
pub(crate) async fn install_callback(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    path: (&str, &str),
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::Slack;
    let Some(record) = spend_state(
        state,
        headers,
        query,
        path,
        WorkspaceOAuthFlow::SlackInstall,
    )
    .await
    else {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            None,
            ConnectCallbackError::LinkInvalid,
        );
    };
    // Whoever started the install may still connect the project.
    let finished =
        match started_by_may_manage(state, &record, SLACK_CONNECT_PERMISSION_MESSAGE).await {
            Ok(()) => finish_install(state, query, &record).await,
            Err(refusal) => Err(refusal),
        };
    finished.unwrap_or_else(|refusal| answer_refusal(state, provider, &record, &refusal))
}

async fn finish_install(
    state: &PlatformDomainState,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.slack_connect;
    let (client_id, client_secret) = app.credentials()?;
    let code = code_of(query)?;
    let (project, user) = record_ids(record)?;
    let redirect_uri = install_redirect_uri(state, &record.project_id, &record.user_id);
    let answer = token_request(
        app,
        "oauth.v2.access",
        &[
            ("code", code),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", &redirect_uri),
        ],
    )
    .await?;
    let installation = read_installation(&answer).ok_or_else(|| {
        could_not_finish("Slack named no workspace or organization for the installation.")
    })?;
    let bot_token = text_of(answer.get("access_token"));
    if bot_token.is_empty() {
        return Err(could_not_finish("Slack returned no bot token."));
    }
    let bot_user_id = text_of(answer.get("bot_user_id"));
    let authed_user = answer.get("authed_user");
    let slack_user_id = text_of(authed_user.and_then(|person| person.get("id")));
    // A token of their own only for an app whose manifest asks for user
    // scopes: kept as before, and used for nothing.
    let slack_user_token = text_of(authed_user.and_then(|person| person.get("access_token")));
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| could_not_finish("No database to keep the connection in."))?;
    let existing = project_connection(state, pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?;
    let slack = slack_client_for_state(state);
    let (misc_data, replaces) = installed_connection(
        &installation,
        &bot_token,
        &bot_user_id,
        existing.as_ref(),
        &slack,
    )
    .await;
    save_project_connection(
        pool,
        project,
        existing.as_ref(),
        &installation.workspace_project_id,
        &kept_token(state, &bot_token),
        &misc_data,
        replaces.as_deref(),
    )
    .await?;
    // Who installed it: their Slack account is theirs in the project.
    if !slack_user_id.is_empty() {
        save_person_link(
            pool,
            project,
            user,
            SLACK,
            &slack_user_id,
            &kept_token(state, &slack_user_token),
            &json!({ "userId": slack_user_id }),
        )
        .await
        .map_err(|err| could_not_finish(err.to_string()))?;
        // The app's Home tab, drawn for whoever installed it (`SlackHome`), detached from the redirect.
        refresh_home_after_connect(state, pool, project, slack_user_id);
    }
    Ok(back_to_page(state, record))
}

/// `GET /slack/auth/{projectId}/{userId}/user`: where Slack sends the browser
/// back once someone signed in with Slack, answered like the install.
pub(crate) async fn sign_in_callback(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    path: (&str, &str),
    query: &HashMap<String, String>,
) -> Response {
    let provider = ConnectProvider::Slack;
    let Some(record) = spend_state(
        state,
        headers,
        query,
        path,
        WorkspaceOAuthFlow::SlackUserSignIn,
    )
    .await
    else {
        return oauth_state::redirect_with_error(
            &state.config,
            provider,
            None,
            ConnectCallbackError::LinkInvalid,
        );
    };
    // Whoever started the sign-in is still a member of the project.
    let finished = match started_by_is_member(state, &record).await {
        Ok(()) => finish_sign_in(state, query, &record).await,
        Err(refusal) => Err(refusal),
    };
    finished.unwrap_or_else(|refusal| answer_refusal(state, provider, &record, &refusal))
}

async fn finish_sign_in(
    state: &PlatformDomainState,
    query: &HashMap<String, String>,
    record: &WorkspaceOAuthStateRecord,
) -> Result<Response, Refusal> {
    let app = &state.slack_connect;
    let (client_id, client_secret) = app.credentials()?;
    let code = code_of(query)?;
    let (project, user) = record_ids(record)?;
    let redirect_uri = sign_in_redirect_uri(state, &record.project_id, &record.user_id);
    let answer = token_request(
        app,
        "openid.connect.token",
        &[
            ("code", code),
            ("client_id", client_id),
            ("client_secret", client_secret),
            ("redirect_uri", &redirect_uri),
        ],
    )
    .await?;
    let claims = id_token_claims(answer.get("id_token"))?;
    let pool = state
        .store
        .pg_pool()
        .ok_or_else(|| could_not_finish("No database to keep the account in."))?;
    // The project's Slack, which the account must be of.
    let connection = project_connection(state, pool, project)
        .await
        .map_err(|err| could_not_finish(err.to_string()))?
        .ok_or_else(|| {
            refused(
                ConnectCallbackError::SlackNotInstalled,
                "The project is not connected to a Slack workspace.",
            )
        })?;
    let slack = slack_client_for_state(state);
    if !is_account_of_connection(
        pool,
        &slack,
        project,
        &connection,
        &text_of(claims.get("https://slack.com/team_id")),
        &text_of(claims.get("https://slack.com/enterprise_id")),
    )
    .await
    {
        return Err(refused(
            ConnectCallbackError::SlackOtherWorkspace,
            "The Slack account belongs to a different workspace from the project's.",
        ));
    }
    let slack_user_id = text_of(claims.get("https://slack.com/user_id"));
    if slack_user_id.is_empty() {
        return Err(could_not_finish("Slack's ID token named no Slack user."));
    }
    // Started from a Connect button in Slack: verify the signed-in Slack user is the
    // one that pressed it BEFORE saving any account link.
    let connect_token = record
        .payload
        .as_ref()
        .and_then(|p| p.get("connectToken"))
        .and_then(Value::as_str);
    let peeked_connect_request = match connect_token {
        Some(token) => {
            oauth_state::peek_connect_request(
                state.workspace_cache.as_ref(),
                state.config.now(),
                token,
                SLACK,
                &record.project_id,
            )
            .await
        }
        None => None,
    };
    if let Some(ref req) = peeked_connect_request {
        if req.workspace_user_id != slack_user_id {
            return Err(refused(
                ConnectCallbackError::SlackOtherAccount,
                "The Slack account signed in is not the one that pressed the Connect button.",
            ));
        }
    }

    save_person_link(
        pool,
        project,
        user,
        SLACK,
        &slack_user_id,
        &kept_token(state, &text_of(answer.get("access_token"))),
        &json!({ "userId": slack_user_id }),
    )
    .await
    .map_err(|err| could_not_finish(err.to_string()))?;
    // The app's Home tab, which asked them to connect, fills in (`SlackHome`) while the browser
    // is already on its way back.
    refresh_home_after_connect(state, pool, project, slack_user_id);

    let Some(token) = connect_token else {
        return Ok(back_to_page(state, record));
    };
    let params = finish_slack_connect_request(
        state,
        pool,
        &SlackConnectCompletion {
            project,
            user,
            token,
            was_peeked: peeked_connect_request.is_some(),
            connection: &connection,
            slack: &slack,
        },
    )
    .await;
    Ok(back_to_page_with_params(state, record, &params))
}

struct SlackConnectCompletion<'a> {
    project: Uuid,
    user: Uuid,
    token: &'a str,
    was_peeked: bool,
    connection: &'a ProjectConnection,
    slack: &'a SlackClient,
}

async fn finish_slack_connect_request(
    state: &PlatformDomainState,
    pool: &PgPool,
    completion: &SlackConnectCompletion<'_>,
) -> Vec<(String, String)> {
    let &SlackConnectCompletion {
        project,
        user,
        token,
        was_peeked,
        connection,
        slack,
    } = completion;
    let spent = if was_peeked {
        oauth_state::take_connect_request(
            state.workspace_lock_cache.as_ref(),
            state.config.now(),
            token,
            SLACK,
            &project.to_string(),
        )
        .await
    } else {
        None
    };
    let Some(request) = spent else {
        return vec![(
            CONNECT_REQUEST_OUTCOME_QUERY_PARAM.to_owned(),
            ConnectRequestOutcome::Expired.as_str().to_owned(),
        )];
    };

    let (outcome, answer) =
        oauth_state::complete_connect_request(state, pool, project, user, &request).await;

    let mut delivered = false;
    if !connection.auth_token.is_empty() {
        if let Some(channel_id) = request
            .slack
            .as_ref()
            .and_then(|s| s.channel_id.as_deref())
            .filter(|c| !c.is_empty())
        {
            delivered = slack
                .chat_post_ephemeral(
                    &connection.auth_token,
                    channel_id,
                    &request.workspace_user_id,
                    &answer.text,
                    Some(&answer.slack_blocks().blocks),
                    request.slack.as_ref().and_then(|s| s.thread_ts.as_deref()),
                )
                .await
                .is_ok();
        }
    }

    let final_outcome = if outcome.points_to_chat_answer()
        && request
            .slack
            .as_ref()
            .and_then(|s| s.channel_id.as_deref())
            .is_some()
        && !delivered
    {
        ConnectRequestOutcome::NotAnswered
    } else {
        outcome
    };

    let mut params = vec![(
        CONNECT_REQUEST_OUTCOME_QUERY_PARAM.to_owned(),
        final_outcome.as_str().to_owned(),
    )];
    if let Some(ref slack_place) = request.slack {
        let back_to = slack_place
            .channel_id
            .as_deref()
            .or(slack_place.direct_message_channel_id.as_deref());
        let team = slack_place.team_id.as_deref();
        if let (Some(ch), Some(tm)) = (back_to, team) {
            if oauth_state::is_valid_slack_id(ch) && oauth_state::is_valid_slack_id(tm) {
                params.push((
                    CONNECT_REQUEST_SLACK_CHANNEL_QUERY_PARAM.to_owned(),
                    ch.to_owned(),
                ));
                params.push((
                    CONNECT_REQUEST_SLACK_TEAM_QUERY_PARAM.to_owned(),
                    tm.to_owned(),
                ));
            }
        }
    }
    params
}

/// Draws the Slack Home tab of somebody who has just connected their Slack account
/// (`SlackAPI.refreshHomeAfterConnect`), detached from the redirect so the browser never waits
/// on Slack and a Slack failure never fails the connection.
fn refresh_home_after_connect(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
    slack_user_id: String,
) {
    if slack_user_id.trim().is_empty() {
        return;
    }
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
    let origin = state.slack_connect.api_origin.as_str();
    let slack = SlackClient::new(origin, origin.starts_with("https://slack.com/"));
    let ctx = SlackHomeRefreshContext {
        pool: pool.clone(),
        service,
        auth_resolver: state.auth_resolver.clone(),
        slack,
        product_name: installation_brand().name().to_owned(),
        dashboard_url: Some(oauth_state::dashboard_client_url(&state.config)),
    };
    ou_runtime::requests::spawn(async move {
        refresh_after_connect(&ctx, project, &slack_user_id).await;
    });
}

/// The page the connection started from, the connection made.
fn back_to_page(state: &PlatformDomainState, record: &WorkspaceOAuthStateRecord) -> Response {
    back_to_page_with_params(state, record, &[])
}

fn back_to_page_with_params(
    state: &PlatformDomainState,
    record: &WorkspaceOAuthStateRecord,
    params: &[(String, String)],
) -> Response {
    let borrowed: Vec<(&str, &str)> = params
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    oauth_state::redirect_response(&oauth_state::page_url(
        &state.config,
        ConnectProvider::Slack,
        &record.project_id,
        record.start_page,
        &borrowed,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::routing::post;
    use axum::{Json, Router};
    use ou_http_kit::ssrf::AllowlistEntry;
    use tokio::net::TcpListener;

    fn connection(workspace_project_id: &str, misc_data: Value) -> ProjectConnection {
        ProjectConnection {
            id: Uuid::nil(),
            workspace_project_id: workspace_project_id.to_owned(),
            auth_token: String::new(),
            misc_data,
        }
    }

    #[test]
    fn an_install_names_its_workspace_and_organization() {
        let workspace = read_installation(&json!({
            "team": { "id": " T1 ", "name": "Acme" },
            "enterprise": { "id": "E9", "name": "Acme Group" },
        }));
        assert_eq!(
            workspace,
            Some(SlackInstallation {
                workspace_project_id: "T1".into(),
                is_enterprise_install: false,
                team_id: "T1".into(),
                team_name: "Acme".into(),
                enterprise: Some(("E9".into(), "Acme Group".into())),
            })
        );
        let organization = read_installation(&json!({
            "team": null,
            "enterprise": { "id": "E9", "name": "Acme Group" },
            "is_enterprise_install": "true",
        }));
        assert_eq!(
            organization.map(|it| (it.workspace_project_id, it.is_enterprise_install)),
            Some(("E9".to_owned(), true))
        );
        // An organization's install that names no organization is a workspace's, or nothing.
        assert_eq!(
            read_installation(&json!({ "is_enterprise_install": true })),
            None
        );
        assert_eq!(read_installation(&json!({ "team": { "name": "x" } })), None);
    }

    #[tokio::test]
    async fn a_workspace_replaces_only_its_own_organizations_connection() -> Result<(), &'static str>
    {
        let slack = SlackClient::new("http://127.0.0.1:1", false);
        let installation = read_installation(&json!({
            "team": { "id": "T1", "name": "Acme" },
            "enterprise": { "id": "E9", "name": "Acme Group" },
        }))
        .ok_or("no installation")?;
        let of_organization = connection("E9", json!({ "isEnterpriseInstall": true }));
        let (misc, replaces) = installed_connection(
            &installation,
            "xoxb",
            "UBOT",
            Some(&of_organization),
            &slack,
        )
        .await;
        assert_eq!(replaces.as_deref(), Some("E9"));
        assert_eq!(
            misc,
            json!({
                "teamId": "T1", "teamName": "Acme", "botUserId": "UBOT",
                "enterpriseId": "E9", "enterpriseName": "Acme Group",
            })
        );
        let other_organization = connection("E7", json!({ "isEnterpriseInstall": true }));
        assert_eq!(
            installed_connection(
                &installation,
                "xoxb",
                "UBOT",
                Some(&other_organization),
                &slack
            )
            .await
            .1,
            None
        );
        let other_workspace = connection("T2", json!({ "teamId": "T2" }));
        assert_eq!(
            installed_connection(
                &installation,
                "xoxb",
                "UBOT",
                Some(&other_workspace),
                &slack
            )
            .await
            .1,
            None
        );
        let same_workspace = connection("T1", json!({ "teamId": "T1" }));
        assert_eq!(
            installed_connection(&installation, "xoxb", "UBOT", Some(&same_workspace), &slack)
                .await
                .1,
            None
        );
        Ok(())
    }

    #[test]
    fn stored_account_membership_matches_workspace_or_organization() -> Result<(), &'static str> {
        let org = organization::read_connection(
            &json!({
                "isEnterpriseInstall": true,
                "enterpriseId": "E9",
                "workspaces": [{ "id": "T5", "name": "Ops" }],
            }),
            "E9",
        )
        .ok_or("no org")?;
        assert_eq!(org.enterprise_id, "E9");
        assert!(org.workspaces.iter().any(|w| w.id == "T5"));
        assert!(!org.workspaces.iter().any(|w| w.id == "T7"));
        Ok(())
    }

    #[test]
    fn the_id_token_is_read_in_either_alphabet() -> Result<(), Refusal> {
        let claims = json!({ "https://slack.com/user_id": "U1", "name": "Añа ~?>" });
        let payload = URL_SAFE_NO_PAD.encode(claims.to_string());
        let read = id_token_claims(Some(&json!(format!("h.{payload}.s"))))?;
        assert_eq!(Value::Object(read), claims);
        let standard = base64::engine::general_purpose::STANDARD.encode(claims.to_string());
        let read = id_token_claims(Some(&json!(format!("h.{standard}.s"))))?;
        assert_eq!(Value::Object(read), claims);
        for unreadable in [
            json!("no-dots"),
            json!("h.!!!.s"),
            json!(7),
            json!("h.W10.s"),
        ] {
            assert_eq!(
                id_token_claims(Some(&unreadable)).map_err(|refusal| refusal.code),
                Err(ConnectCallbackError::CouldNotFinish),
                "{unreadable}"
            );
        }
        Ok(())
    }

    #[test]
    fn the_manifest_names_the_server_and_its_scopes() {
        let manifest = app_manifest_for("https://status.acme.test");
        assert_eq!(
            manifest.pointer("/oauth_config/redirect_urls/0"),
            Some(&json!("https://status.acme.test/api/slack/auth"))
        );
        assert!(!manifest.to_string().contains(SERVER_URL_PLACEHOLDER));
        let bot = manifest_scopes("bot");
        assert!(bot.contains(&"channels:history".to_owned()), "{bot:?}");
        assert!(!bot.contains(&"chat:write.public".to_owned()), "{bot:?}");
        assert!(manifest_scopes("user").is_empty());
    }

    #[tokio::test]
    async fn enterprise_org_transitions_token_errors_and_pg_save_are_enforced(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let mock = Router::new()
            .route(
                "/auth.teams.list",
                post(|hdrs: axum::http::HeaderMap| async move {
                    let auth = hdrs
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("fail-list") {
                        return (
                            StatusCode::OK,
                            Json(json!({ "ok": false, "error": "missing_scope" })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({
                            "ok": true,
                            "teams": [{ "id": "T1", "name": "Ops" }]
                        })),
                    )
                }),
            )
            .route(
                "/auth.test",
                post(|hdrs: axum::http::HeaderMap| async move {
                    let auth = hdrs
                        .get(axum::http::header::AUTHORIZATION)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth.contains("good-old") {
                        return (
                            StatusCode::OK,
                            Json(json!({ "ok": true, "team_id": "T3", "enterprise_id": "E9" })),
                        );
                    }
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "invalid_auth" })),
                    )
                }),
            )
            .route(
                "/oauth.http500",
                post(|| async { (StatusCode::INTERNAL_SERVER_ERROR, Json(json!({}))) }),
            )
            .route(
                "/oauth.badclient",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": false, "error": "invalid_client_id" })),
                    )
                }),
            )
            .route(
                "/oauth.emptyerr",
                post(|| async { (StatusCode::OK, Json(json!({ "ok": false }))) }),
            )
            .route(
                "/oauth.ok",
                post(|| async {
                    (
                        StatusCode::OK,
                        Json(json!({ "ok": true, "access_token": "x" })),
                    )
                }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, mock).await;
        });
        let origin = format!("http://{addr}/");
        let slack = SlackClient::new(&origin, false);

        // Enterprise install moving up from workspace T1 (via listed workspaces) stamps channelCache.
        let org_install = read_installation(&json!({
            "team": null,
            "enterprise": { "id": "E9", "name": "Acme Group" },
            "is_enterprise_install": true,
        }))
        .ok_or("missing org install")?;

        let existing_ws = ProjectConnection {
            id: Uuid::nil(),
            workspace_project_id: "T1".to_owned(),
            auth_token: String::new(),
            misc_data: json!({
                "teamId": "T1",
                "channelCache": {
                    "inc-1": { "id": "C1", "name": "inc-1" },
                    "inc-2": { "id": "C2", "name": "inc-2", "teamId": "T1" }
                }
            }),
        };
        let (misc, replaces) =
            installed_connection(&org_install, "ok-tok", "UBOT", Some(&existing_ws), &slack).await;
        assert_eq!(replaces.as_deref(), Some("T1"));
        assert_eq!(misc.get("defaultWorkspaceId"), Some(&json!("T1")));
        assert_eq!(
            misc.pointer("/channelCache/inc-1/teamId"),
            Some(&json!("T1"))
        );

        // Re-installing same org preserves defaultWorkspaceId, channelCache, and records removedWorkspaces.
        let existing_org = ProjectConnection {
            id: Uuid::nil(),
            workspace_project_id: "E9".to_owned(),
            auth_token: String::new(),
            misc_data: json!({
                "isEnterpriseInstall": true,
                "enterpriseId": "E9",
                "defaultWorkspaceId": "T1",
                "channelCache": { "inc": { "id": "C1" } },
                "workspaces": [
                    { "id": "T1", "name": "Ops" },
                    { "id": "T2", "name": "Removed" }
                ]
            }),
        };
        let (reinstalled_ok, replaces_none) =
            installed_connection(&org_install, "ok-tok", "UBOT", Some(&existing_org), &slack).await;
        assert_eq!(replaces_none, None);
        assert_eq!(reinstalled_ok.get("defaultWorkspaceId"), Some(&json!("T1")));
        assert!(reinstalled_ok.get("channelCache").is_some());
        assert_eq!(
            reinstalled_ok.pointer("/removedWorkspaces/0/id"),
            Some(&json!("T2"))
        );

        // auth.teams.list failure falls back to previous workspaces without error.
        let (reinstalled_fail, _) = installed_connection(
            &org_install,
            "fail-list",
            "UBOT",
            Some(&existing_org),
            &slack,
        )
        .await;
        assert!(reinstalled_fail.get("removedWorkspaces").is_none());

        // is_same_organization edge branches: empty ids, same id, enterpriseId match,
        // empty auth token, auth.test ok & auth.test error.
        let ws_empty = connection("", json!({}));
        assert!(!is_same_organization(&ws_empty, &org_install, &[], &slack).await);
        let ws_same = connection("E9", json!({}));
        assert!(is_same_organization(&ws_same, &org_install, &[], &slack).await);
        let ws_with_ent = connection("T9", json!({ "enterpriseId": "E9" }));
        assert!(is_same_organization(&ws_with_ent, &org_install, &[], &slack).await);
        let ws_no_tok = connection("T3", json!({}));
        assert!(!is_same_organization(&ws_no_tok, &org_install, &[], &slack).await);
        let ws_good_tok = ProjectConnection {
            id: Uuid::nil(),
            workspace_project_id: "T3".to_owned(),
            auth_token: "good-old".to_owned(),
            misc_data: json!({}),
        };
        assert!(is_same_organization(&ws_good_tok, &org_install, &[], &slack).await);
        let ws_bad_tok = ProjectConnection {
            id: Uuid::nil(),
            workspace_project_id: "T3".to_owned(),
            auth_token: "bad-old".to_owned(),
            misc_data: json!({}),
        };
        assert!(!is_same_organization(&ws_bad_tok, &org_install, &[], &slack).await);

        // token_request error & success branches.
        let app = SlackConnectApp {
            client_id: Some("cid".into()),
            client_secret: Some("csec".into()),
            api_origin: origin.clone(),
            ssrf_policy: SsrfPolicy {
                allowlist: AllowlistEntry::parse("127.0.0.1").into_iter().collect(),
                ..SsrfPolicy::default()
            },
        };
        assert!(token_request(&app, "oauth.http500", &[("a", "1")])
            .await
            .is_err());
        assert!(token_request(&app, "oauth.badclient", &[("a", "1")])
            .await
            .is_err());
        assert!(token_request(&app, "oauth.emptyerr", &[("a", "1")])
            .await
            .is_err());
        assert!(token_request(&app, "oauth.ok", &[("a", "1")]).await.is_ok());

        // Live PG save_project_connection + is_account_of_connection.
        if let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? {
            let proj = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Slk', $2)"#,
            )
            .bind(proj)
            .bind(format!("slk-{}", proj.simple()))
            .execute(&pool)
            .await?;
            save_project_connection(&pool, proj, None, "T1", "enc", &json!({}), None)
                .await
                .map_err(|r| format!("insert failed: {}", r.reason))?;
            let state = PlatformDomainState::in_memory();
            let loaded = project_connection(&state, &pool, proj)
                .await?
                .ok_or("missing connection")?;
            // Refuses moving to an unrelated workspace.
            assert!(save_project_connection(
                &pool,
                proj,
                Some(&loaded),
                "T2",
                "enc2",
                &json!({}),
                None
            )
            .await
            .is_err());
            // Allows replacing when `replaces` matches.
            save_project_connection(
                &pool,
                proj,
                Some(&loaded),
                "E9",
                "enc3",
                &json!({
                    "isEnterpriseInstall": true,
                    "enterpriseId": "E9",
                    "workspaces": [{ "id": "T1", "name": "Ops" }]
                }),
                Some("T1"),
            )
            .await
            .map_err(|r| format!("replace failed: {}", r.reason))?;
            let loaded_org = project_connection(&state, &pool, proj)
                .await?
                .ok_or("missing org connection")?;
            assert!(!is_account_of_connection(&pool, &slack, proj, &loaded_org, "", "").await);
            assert!(is_account_of_connection(&pool, &slack, proj, &loaded_org, "E9", "").await);
            assert!(is_account_of_connection(&pool, &slack, proj, &loaded_org, "T9", "E9").await);
            assert!(is_account_of_connection(&pool, &slack, proj, &loaded_org, "T1", "").await);
            assert!(!is_account_of_connection(&pool, &slack, proj, &loaded, "T9", "").await);
        }

        // Route error paths: install_url, sign_in_url, install_callback, sign_in_callback.
        let uncfg_state = std::sync::Arc::new(PlatformDomainState::in_memory());
        let anon_hdrs = crate::connect_callback::tests::anonymous_request_headers(
            std::sync::Arc::clone(&uncfg_state),
        )
        .await?;
        assert_eq!(
            install_url(&uncfg_state, &anon_hdrs, &HashMap::new())
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            sign_in_url(&uncfg_state, &anon_hdrs, &HashMap::new())
                .await
                .status(),
            StatusCode::UNAUTHORIZED
        );
        let pid_s = Uuid::new_v4().to_string();
        let uid_s = Uuid::new_v4().to_string();
        let authed = crate::connect_callback::tests::session_request_headers(
            std::sync::Arc::clone(&uncfg_state),
            &uid_s,
            Some(&pid_s),
            &["ProjectOwner"],
            false,
        )
        .await?;
        assert_eq!(
            install_url(&uncfg_state, &authed, &HashMap::new())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            sign_in_url(&uncfg_state, &authed, &HashMap::new())
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        let cb_bad =
            install_callback(&uncfg_state, &anon_hdrs, (&pid_s, &uid_s), &HashMap::new()).await;
        assert_eq!(cb_bad.status(), StatusCode::FOUND);
        let si_bad =
            sign_in_callback(&uncfg_state, &anon_hdrs, (&pid_s, &uid_s), &HashMap::new()).await;
        assert_eq!(si_bad.status(), StatusCode::FOUND);

        // finish_install error paths: no workspace in token answer, no bot token, no PG.
        let cfg_state = PlatformDomainState {
            slack_connect: app,
            ..PlatformDomainState::in_memory()
        };
        let rec = WorkspaceOAuthStateRecord {
            flow: WorkspaceOAuthFlow::SlackInstall,
            project_id: pid_s,
            user_id: uid_s,
            start_page: ConnectStartPage::ProjectSettings,
            browser_binding_hash: String::new(),
            expires_at: None,
            expires_at_ms: None,
            tenant_id: None,
            oidc_nonce: None,
            payload: None,
        };
        assert_eq!(
            finish_install(&uncfg_state, &HashMap::new(), &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::NotConfigured)
        );
        assert_eq!(
            finish_install(&cfg_state, &HashMap::new(), &rec)
                .await
                .err()
                .map(|r| r.code),
            Some(ConnectCallbackError::CouldNotFinish)
        );

        server.abort();
        Ok(())
    }
}
