//! The Slack page of Project Settings, as Node's `SlackAPI` served it to the
//! Dashboard (`packages/App/FeatureSet/Dashboard/src/Components/Slack`):
//!
//! - `GET /slack/channels`: every channel OneUptime can see, read from Slack
//!   page by page and kept as the project's channel cache, by name - for a
//!   project connected to a whole Slack Enterprise organization, the channels
//!   of each workspace OneUptime was added to, each naming its workspace;
//! - `GET /slack/get-all-channels`: the channel cache, read from Slack and
//!   kept first when there is none (the channel list editor);
//! - `PUT /slack/channel-cache`: the edited channel list,
//!   `{ channels: { [name]: id } }`, replaces the cache, and nothing else;
//! - `GET /slack/workspaces`: how the project is connected
//!   (`describeConnection`): to a whole organization - its workspaces, the
//!   default first, and the default - or to one workspace, and whether that
//!   workspace is part of an organization;
//! - `PUT /slack/default-workspace`: `{ workspaceId }`, one of the
//!   organization's workspaces OneUptime was added to, becomes the default;
//! - `POST /slack/channels/test`: a test notification posted in a channel as
//!   the project's bot (`WorkspaceNotificationRuleService
//!   .sendTestNotificationToDestination`), what became of it written in
//!   Notification Logs.
//!
//! Each route asks its caller what Node's asked before this module is called
//! (`dashboards_integrations`'s `workspace_callers`). A whole organization's
//! workspaces are listed again from Slack (`auth.teams.list`) when they are
//! older than ten minutes, when `GET /slack/workspaces?refresh=true` asks for
//! it, or when `PUT /slack/default-workspace` receives a workspace not yet in
//! the cached list.

use std::collections::HashMap;
use std::sync::Arc;

use axum::body::Bytes;
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{SecondsFormat, Utc};
use ou_database_agent::js::{js_trim, locale_compare, utf16_len};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::{find_table, InteractionProps, PgService};
use ou_markdown::{FeedMarkdown, MarkdownArg, MarkdownText};
use ou_model_hooks::feed::user_markdown;
use ou_model_hooks::DashboardUrl;
use ou_notifications::slack::{SlackClient, SlackError};
use ou_notifications::workspace_bot_posts::{BotPost, BotPostResponse, PostBlock};
use ou_notifications::workspace_refusal::describe_slack_error;
use ou_notifications::workspace_user_groups::organization::{
    self, OrganizationConnection, OrganizationWorkspace,
};
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

use crate::connect_callback::caller_ids;
use crate::dashboards_integrations::{
    dashboard_pg_service, decrypt_platform_secret, json_error_response, pinned_json_call,
};
use crate::state::PlatformDomainState;
use crate::workspace_routes::bot_posts;
use crate::{PlatformError, RequestHeaders};

/// What the routes answer a project that is not connected to Slack.
pub const NOT_CONNECTED: &str =
    "Slack is not connected for this project. Please connect Slack first.";

/// `SlackAPI.MAX_CHANNEL_CACHE_ENTRIES`: generous, as up to as many channels
/// are read from Slack.
pub const MAX_CHANNEL_CACHE_ENTRIES: usize = 100_000;

/// `SlackAPI.MAX_CHANNEL_NAME_LENGTH` (Slack's own are at most 80 long).
const MAX_CHANNEL_NAME_LENGTH: usize = 255;

/// Names no channel is kept under (`SlackAPI.RESERVED_CHANNEL_KEYS`).
const RESERVED_CHANNEL_KEYS: [&str; 3] = ["__proto__", "constructor", "prototype"];

/// The channels OneUptime lists: public and private, not archived.
const CHANNEL_TYPES: &str = "public_channel,private_channel";

/// How many pages of channels a workspace is read in at most. Slack is asked
/// for 200 a page, so this reads as many channels as Node's 100 pages of 999
/// did (`getAllWorkspaceChannels`).
const MAX_CHANNEL_PAGES: usize = 500;

/// What `PUT /slack/channel-cache` refuses a body without a map of channels
/// with.
const CHANNELS_NOT_A_MAP: &str =
    "channels must be an object mapping Slack channel names to channel IDs.";

/// What `PUT /slack/default-workspace` refuses a body naming no workspace
/// with.
const CHOOSE_A_WORKSPACE: &str = "Choose a Slack workspace.";

/// What `PUT /slack/default-workspace` refuses a project connected to one
/// workspace with.
const ONE_WORKSPACE: &str = "This project is connected to one Slack workspace. A default workspace is for OneUptime installed for a whole Slack Enterprise organization.";

/// What `PUT /slack/default-workspace` refuses a workspace OneUptime is not
/// added to with.
const WORKSPACE_NOT_ADDED: &str = "OneUptime is not added to this Slack workspace. Add it to the workspace in Slack's organization settings first.";

/// What a test send refuses a project not connected to Slack with.
const TEST_NOT_CONNECTED: &str =
    "This project is not connected to Slack. Please go to Project Settings and connect Slack first.";

/// What a test send refuses a request naming no channel with.
const TEST_NO_DESTINATION: &str =
    "Please choose a channel or a chat to send the test notification to.";

/// What a test send refuses an id Slack could not have made with.
const TEST_INVALID_CHANNEL: &str = "The Slack channel id is not valid.";

/// What a Notification Logs row says of a test notification posted.
const TEST_SENT: &str = "Test notification sent from Project Settings";

/// What a Notification Logs row says of a failure Slack gave no words for.
const SEND_FAILED: &str = "Failed to send message";

/// The longest status message a Notification Logs row keeps.
const MAX_STATUS_MESSAGE_LENGTH: usize = 500;

// ---------------------------------------------------------------------------
// The project's connection (`WorkspaceProjectAuthTokenService`)
// ---------------------------------------------------------------------------

/// The project's Slack connection, as `getProjectAuth` reads it: the newest,
/// its bot token decrypted.
struct Connection {
    id: Uuid,
    workspace_project_id: String,
    auth_token: String,
    misc_data: Value,
}

impl Connection {
    /// The whole Slack Enterprise organization it is installed for, as it
    /// stores it (`SlackOrganization.readConnection`); none for a connection
    /// to one workspace.
    fn organization(&self) -> Option<OrganizationConnection> {
        organization::read_connection(&self.misc_data, &self.workspace_project_id)
    }
}

async fn read_connection(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
) -> Result<Option<Connection>, sqlx::Error> {
    let Some(row) = sqlx::query(
        r#"SELECT "_id", "workspaceProjectId", "authToken", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = 'Slack' AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC LIMIT 1"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await?
    else {
        return Ok(None);
    };
    let token: Option<String> = row.try_get("authToken")?;
    Ok(Some(Connection {
        id: row.try_get("_id")?,
        workspace_project_id: row
            .try_get::<Option<String>, _>("workspaceProjectId")?
            .unwrap_or_default(),
        auth_token: token
            .filter(|token| !token.trim().is_empty())
            .map(|token| decrypt_platform_secret(state, &token))
            .unwrap_or_default(),
        misc_data: row
            .try_get::<Option<Value>, _>("miscData")?
            .unwrap_or_else(|| json!({})),
    }))
}

/// The project's connection with a bot token: what every route but the
/// channel list editor's save needs.
async fn connected(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
) -> Result<Connection, Response> {
    match read_connection(state, pool, project).await {
        Ok(Some(connection)) if !connection.auth_token.is_empty() => Ok(connection),
        Ok(_) => Err(json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED)),
        Err(error) => Err(unavailable(&error)),
    }
}

fn unavailable(error: &sqlx::Error) -> Response {
    tracing::error!(error = %error, "the project's Slack connection could not be read or written");
    PlatformError::Internal(
        "The project's Slack connection could not be read. Please try again.".into(),
    )
    .into_response()
}

/// Sets the keys of `fields` in the connection's `miscData`, and nothing else
/// of it, while it is still stored under `workspace_project_id` (one that was
/// removed or replaced meanwhile is left alone).
async fn set_misc_data(
    pool: &PgPool,
    connection: &Connection,
    fields: Map<String, Value>,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "WorkspaceProjectAuthToken"
           SET "miscData" = (CASE WHEN jsonb_typeof("miscData") = 'object' THEN "miscData"
                                  ELSE '{}'::jsonb END) || $3::jsonb,
               "updatedAt" = NOW(), "version" = "version" + 1
           WHERE "_id" = $1 AND "workspaceProjectId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(connection.id)
    .bind(&connection.workspace_project_id)
    .bind(Value::Object(fields))
    .execute(pool)
    .await?;
    Ok(())
}

/// Whether JavaScript takes a stored value for true.
fn is_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => false,
        Some(Value::Bool(value)) => *value,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// A trimmed text, or empty for anything else (`SlackOrganization.textOf`).
fn text_of(value: Option<&Value>) -> String {
    value
        .and_then(Value::as_str)
        .map(|text| js_trim(text).to_owned())
        .unwrap_or_default()
}

fn now_text() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// Whether `id` is one Slack could have made a conversation (`C0123ABCD`,
/// `G...`, `D...`): `SlackAPI.CHANNEL_ID_PATTERN`, `SLACK_CHANNEL_ID_REGEX`.
pub fn is_slack_channel_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.bytes().all(|byte| byte.is_ascii_alphanumeric())
}

// ---------------------------------------------------------------------------
// Reading every channel (`SlackUtil.getAllWorkspaceChannels`)
// ---------------------------------------------------------------------------

/// A channel Slack listed (`WorkspaceChannel`).
#[derive(Debug, Clone)]
struct ListedChannel {
    id: String,
    name: String,
    /// The workspace of an organization it is in; none for a project
    /// connected to one workspace.
    team_id: Option<String>,
}

/// Slack's Web API, where the server's Slack app is.
fn slack_client(state: &PlatformDomainState) -> SlackClient {
    let origin = state.slack_connect.api_origin.as_str();
    SlackClient::new(origin, origin.starts_with("https://slack.com/"))
}

/// The workspaces of an organization to read channels in, in order: the
/// default first, then the others (`SlackOrganization.getWorkspaceIdsToSearch`).
fn workspace_ids_to_search(organization: &OrganizationConnection) -> Vec<String> {
    let mut ids: Vec<String> = organization
        .workspaces
        .iter()
        .map(|workspace| workspace.id.clone())
        .collect();
    if let Some(default) = &organization.default_workspace_id {
        if !ids.contains(default) {
            ids.insert(0, default.clone());
        }
    }
    ids
}

/// Every channel OneUptime can see: the workspace's, or each workspace's of
/// an organization, the default first. They are kept as the channel cache
/// (`updateChannelsInCache`) - by their lower-cased names, the first listed
/// where an organization's workspaces have a channel of one name. A
/// workspace's own fail as Slack refused them; an organization's only when
/// no workspace of it lists any.
async fn read_all_channels(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
    connection: &Connection,
    organization: Option<&OrganizationConnection>,
) -> Result<Vec<ListedChannel>, String> {
    let slack = slack_client(state);
    let workspaces: Vec<Option<String>> = match organization {
        Some(organization) => workspace_ids_to_search(organization)
            .into_iter()
            .map(Some)
            .collect(),
        None => vec![None],
    };
    let now = now_text();
    let mut channels: Vec<ListedChannel> = Vec::new();
    let mut at_key: HashMap<String, usize> = HashMap::new();
    let mut listed_cache = Map::new();
    let mut listed_workspaces = 0usize;
    let mut first_error: Option<SlackError> = None;
    for team in workspaces {
        let mut cursor: Option<String> = None;
        let mut pages = 0usize;
        let listed = loop {
            let page = slack
                .conversations_list_in(
                    &connection.auth_token,
                    CHANNEL_TYPES,
                    team.as_deref(),
                    cursor.as_deref(),
                )
                .await;
            let (page, next) = match page {
                Ok(page) => page,
                Err(error) => break Err(error),
            };
            for channel in page {
                if channel.id.is_empty() || channel.name.is_empty() {
                    continue;
                }
                let channel = ListedChannel {
                    id: channel.id,
                    name: channel.name,
                    team_id: team.clone(),
                };
                let lowered = channel.name.to_lowercase();
                if !listed_cache.contains_key(&lowered) {
                    let mut entry = json!({
                        "id": channel.id,
                        "name": channel.name,
                        "workspaceType": "Slack",
                        "lastUpdated": now,
                    });
                    if let Some(team) = &channel.team_id {
                        entry["teamId"] = json!(team);
                    }
                    listed_cache.insert(lowered, entry);
                }
                // An organization's are told apart by their ids: each of its
                // workspaces can have a channel of one name.
                let key = if organization.is_some() {
                    channel.id.clone()
                } else {
                    channel.name.clone()
                };
                match at_key.get(&key) {
                    Some(&at) => channels[at] = channel,
                    None => {
                        at_key.insert(key, channels.len());
                        channels.push(channel);
                    }
                }
            }
            pages += 1;
            match next {
                Some(next) if pages < MAX_CHANNEL_PAGES => cursor = Some(next),
                _ => break Ok(()),
            }
        };
        match listed {
            Ok(()) => listed_workspaces += 1,
            Err(error) if organization.is_none() => return Err(describe_slack_error(&error)),
            Err(error) => {
                tracing::error!(
                    project_id = %project,
                    team_id = team.as_deref().unwrap_or_default(),
                    error = %error,
                    "a workspace of a Slack organization's installation did not list its channels"
                );
                if first_error.is_none() {
                    first_error = Some(error);
                }
            }
        }
    }
    if listed_workspaces == 0 {
        if let Some(error) = first_error {
            return Err(describe_slack_error(&error));
        }
    }
    // The channels are answered whether or not they could be kept.
    if let Err(error) = keep_channels(state, pool, project, listed_cache).await {
        tracing::error!(project_id = %project, error = %error, "the Slack channels read could not be kept");
    }
    Ok(channels)
}

/// Keeps channels read from Slack in the channel cache, beside those kept
/// before (`updateChannelsInCache`). Where an organization's workspaces each
/// have a channel of one name, the default workspace's stays kept under it:
/// a rule that names no workspace looks for its channel there first.
async fn keep_channels(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
    listed: Map<String, Value>,
) -> Result<(), sqlx::Error> {
    let Some(connection) = read_connection(state, pool, project).await? else {
        return Ok(());
    };
    let default = connection
        .organization()
        .and_then(|organization| organization.default_workspace_id);
    let mut cache = connection
        .misc_data
        .get("channelCache")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    for (name, entry) in listed {
        if let Some(default) = default.as_deref() {
            let kept_in = cache
                .get(&name)
                .and_then(|kept| kept.get("teamId"))
                .and_then(Value::as_str);
            let listed_in = entry
                .get("teamId")
                .and_then(Value::as_str)
                .filter(|team| !team.is_empty());
            if kept_in == Some(default) && listed_in.is_some_and(|team| team != default) {
                continue;
            }
        }
        cache.insert(name, entry);
    }
    let mut fields = Map::new();
    fields.insert("channelCache".into(), Value::Object(cache));
    set_misc_data(pool, &connection, fields).await
}

// ---------------------------------------------------------------------------
// GET /slack/channels, GET /slack/get-all-channels, PUT /slack/channel-cache
// ---------------------------------------------------------------------------

/// `GET /slack/channels`: every channel OneUptime can see, read from Slack
/// now and kept, by name and then by workspace; for an organization's
/// installation each says its workspace, and the answer the organization.
pub(crate) async fn channels(state: &PlatformDomainState, headers: &RequestHeaders) -> Response {
    let (project, _) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED);
    };
    let connection = match connected(state, pool, project).await {
        Ok(connection) => connection,
        Err(refused) => return refused,
    };
    let slack = slack_client(state);
    let organization = organization::get_of_connection(
        pool,
        &slack,
        project,
        &connection.workspace_project_id,
        &connection.auth_token,
        &connection.misc_data,
        false,
    )
    .await;
    let mut channels =
        match read_all_channels(state, pool, project, &connection, organization.as_ref()).await {
            Ok(channels) => channels,
            Err(reason) => return json_error_response(StatusCode::BAD_REQUEST, reason),
        };
    let workspace_name = |channel: &ListedChannel| match (&organization, &channel.team_id) {
        (Some(organization), Some(team)) => organization::workspace_name(organization, team),
        _ => String::new(),
    };
    channels.sort_by(|a, b| {
        locale_compare(&a.name, &b.name)
            .then_with(|| locale_compare(&workspace_name(a), &workspace_name(b)))
    });
    let listed: Vec<Value> = channels
        .iter()
        .map(|channel| {
            let mut item = json!({ "id": channel.id, "name": channel.name });
            if let (Some(_), Some(team)) = (&organization, &channel.team_id) {
                item["teamId"] = json!(team);
                item["workspaceName"] = json!(workspace_name(channel));
            }
            item
        })
        .collect();
    let mut answer = json!({ "channels": listed });
    if let Some(organization) = &organization {
        answer["organizationName"] = json!(organization.enterprise_name);
    }
    Json(answer).into_response()
}

/// `GET /slack/get-all-channels`: the channel cache the channel list editor
/// edits, `{ [name]: { id, name, lastUpdated, ... } }` - read from Slack and
/// kept first when the project has none.
pub(crate) async fn channel_cache(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
) -> Response {
    let (project, _) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED);
    };
    let connection = match connected(state, pool, project).await {
        Ok(connection) => connection,
        Err(refused) => return refused,
    };
    let mut misc_data = connection.misc_data.clone();
    if !is_truthy(misc_data.get("channelCache")) {
        let slack = slack_client(state);
        let organization = organization::get_of_connection(
            pool,
            &slack,
            project,
            &connection.workspace_project_id,
            &connection.auth_token,
            &connection.misc_data,
            false,
        )
        .await;
        if let Err(reason) =
            read_all_channels(state, pool, project, &connection, organization.as_ref()).await
        {
            return json_error_response(StatusCode::BAD_REQUEST, reason);
        }
        misc_data = match read_connection(state, pool, project).await {
            Ok(Some(connection)) => connection.misc_data,
            Ok(None) => json!({}),
            Err(error) => return unavailable(&error),
        };
    }
    let cache = misc_data
        .get("channelCache")
        .filter(|cache| cache.is_object())
        .cloned()
        .unwrap_or_else(|| json!({}));
    Json(cache).into_response()
}

/// The channel list editor's `{ [channelName]: channelId }` map, as the
/// channel cache keeps it (`SlackAPI.parseChannelCacheInput`): each by its
/// lower-cased name, with its name and id trimmed and the time it was saved.
/// Blank rows are left out, as the editor always left them; anything that is
/// not a name and a Slack channel id is refused, in the words a person reads.
pub fn parse_channel_cache_input(
    input: Option<&Value>,
    last_updated: &str,
) -> Result<Map<String, Value>, String> {
    let Some(Value::Object(entries)) = input else {
        return Err(CHANNELS_NOT_A_MAP.to_owned());
    };
    if entries.len() > MAX_CHANNEL_CACHE_ENTRIES {
        return Err(format!(
            "A Slack channel list can hold at most {MAX_CHANNEL_CACHE_ENTRIES} channels."
        ));
    }
    let mut cache = Map::new();
    for (raw_name, raw_id) in entries {
        let Value::String(raw_id) = raw_id else {
            return Err(format!(
                "The channel ID for \"{raw_name}\" must be a string."
            ));
        };
        let (name, id) = (js_trim(raw_name), js_trim(raw_id));
        if name.is_empty() || id.is_empty() {
            continue;
        }
        let key = name.to_lowercase();
        if utf16_len(name) > MAX_CHANNEL_NAME_LENGTH
            || RESERVED_CHANNEL_KEYS.contains(&key.as_str())
        {
            return Err(format!("\"{name}\" is not a valid channel name."));
        }
        if !is_slack_channel_id(id) {
            return Err(format!(
                "\"{id}\" is not a valid Slack channel ID (for example C0123456789)."
            ));
        }
        cache.insert(
            key,
            json!({ "id": id, "name": name, "lastUpdated": last_updated }),
        );
    }
    Ok(cache)
}

/// `PUT /slack/channel-cache`: the edited channel list replaces the channel
/// cache, and nothing else of the connection
/// (`WorkspaceProjectAuthTokenService.replaceSlackChannelCache`). A channel
/// kept with the workspace of an organization it is in keeps it: the editor
/// saves names and ids only. Answers `{ channelCache }`, as saved from the
/// body.
pub(crate) async fn replace_channel_cache(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Response {
    let (project, _) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let channel_cache = match parse_channel_cache_input(body.get("channels"), &now_text()) {
        Ok(cache) => cache,
        Err(reason) => return json_error_response(StatusCode::BAD_REQUEST, reason),
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED);
    };
    let connection = match read_connection(state, pool, project).await {
        Ok(Some(connection)) => connection,
        Ok(None) => return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED),
        Err(error) => return unavailable(&error),
    };
    let mut workspace_of_channel: HashMap<&str, &str> = HashMap::new();
    if let Some(kept) = connection
        .misc_data
        .get("channelCache")
        .and_then(Value::as_object)
    {
        for entry in kept.values() {
            let id = entry.get("id").and_then(Value::as_str);
            let team = entry
                .get("teamId")
                .and_then(Value::as_str)
                .filter(|team| !team.is_empty());
            if let (Some(id), Some(team)) = (id, team) {
                workspace_of_channel.insert(id, team);
            }
        }
    }
    let stored: Map<String, Value> = channel_cache
        .iter()
        .map(|(name, entry)| {
            let mut entry = entry.clone();
            let team = entry
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| workspace_of_channel.get(id).copied());
            if let Some(team) = team {
                entry["teamId"] = json!(team);
            }
            (name.clone(), entry)
        })
        .collect();
    let mut fields = Map::new();
    fields.insert("channelCache".into(), Value::Object(stored));
    if let Err(error) = set_misc_data(pool, &connection, fields).await {
        return unavailable(&error);
    }
    Json(json!({ "channelCache": channel_cache })).into_response()
}

// ---------------------------------------------------------------------------
// GET /slack/workspaces, PUT /slack/default-workspace
// ---------------------------------------------------------------------------

fn workspaces_json(workspaces: &[OrganizationWorkspace]) -> Value {
    workspaces
        .iter()
        .map(|workspace| json!({ "id": workspace.id, "name": workspace.name }))
        .collect()
}

/// The Enterprise organization a project's connection to one workspace is
/// part of, empty for none, for a connection made before installs recorded
/// it (`SlackOrganization.getEnterpriseIdOfWorkspace`): as Slack says now
/// (`auth.test`), kept for the next time. Empty when Slack cannot say, and
/// then nothing is kept.
async fn enterprise_id_of_workspace(
    state: &PlatformDomainState,
    pool: &PgPool,
    connection: &Connection,
) -> String {
    if connection.auth_token.is_empty() || connection.workspace_project_id.is_empty() {
        return String::new();
    }
    let url = format!(
        "{}/auth.test",
        state.slack_connect.api_origin.trim_end_matches('/')
    );
    let answer = pinned_json_call(
        &state.slack_connect.ssrf_policy,
        "Slack address",
        Method::POST,
        &url,
        Some(&connection.auth_token),
        Some("application/x-www-form-urlencoded"),
        Some(Bytes::new()),
    )
    .await;
    let enterprise_id = match answer {
        Ok((status, body)) if status.is_success() && body.get("ok") == Some(&Value::Bool(true)) => {
            text_of(body.get("enterprise_id"))
        }
        Ok(_) => return String::new(),
        Err(error) => {
            tracing::debug!(error = %error, "Slack did not say whether a workspace is in an organization");
            return String::new();
        }
    };
    let mut fields = Map::new();
    fields.insert("enterpriseId".into(), json!(enterprise_id));
    if let Err(error) = set_misc_data(pool, connection, fields).await {
        tracing::debug!(error = %error, "the organization of a Slack workspace could not be kept");
    }
    enterprise_id
}

/// How the project is connected, as Project Settings and the rule form read
/// it (`SlackAPI.describeConnection`): a whole organization's installation -
/// its name, the workspaces OneUptime was added to (refreshed when stale or
/// asked with `refresh`), with the default first, the default, and the
/// workspaces it was removed from - or one workspace, and whether it is part
/// of an organization, as its install recorded or, for one made before
/// installs recorded it, as Slack says now.
async fn describe_connection(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
    connection: &Connection,
    refresh: bool,
) -> Value {
    let slack = slack_client(state);
    if let Some(organization) = organization::get_of_connection(
        pool,
        &slack,
        project,
        &connection.workspace_project_id,
        &connection.auth_token,
        &connection.misc_data,
        refresh,
    )
    .await
    {
        return json!({
            "isOrganization": true,
            "isInOrganization": true,
            "organizationName": organization.enterprise_name,
            "workspaces": workspaces_json(&organization.workspaces),
            "defaultWorkspaceId": organization.default_workspace_id,
            "removedWorkspaces": workspaces_json(&organization.removed_workspaces),
        });
    }
    let misc_data = &connection.misc_data;
    let is_in_organization = match misc_data.get("enterpriseId") {
        None => !enterprise_id_of_workspace(state, pool, connection)
            .await
            .is_empty(),
        stored => is_truthy(stored),
    };
    json!({
        "isOrganization": false,
        "isInOrganization": is_in_organization,
        "organizationName": misc_data.get("enterpriseName").and_then(Value::as_str).unwrap_or_default(),
        "workspaces": [],
        "defaultWorkspaceId": null,
        "removedWorkspaces": [],
    })
}

/// `GET /slack/workspaces`: how the project is connected to Slack.
pub(crate) async fn workspaces(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    refresh: bool,
) -> Response {
    let (project, _) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED);
    };
    let connection = match connected(state, pool, project).await {
        Ok(connection) => connection,
        Err(refused) => return refused,
    };
    Json(describe_connection(state, pool, project, &connection, refresh).await).into_response()
}

/// `PUT /slack/default-workspace`: `{ workspaceId }` becomes the default
/// workspace of a whole organization's installation - where a rule that
/// names no workspace opens its channel, and looks first for one it names
/// (`WorkspaceProjectAuthTokenService.updateSlackOrganization`). The channels
/// kept as another workspace's are dropped from the cache, so they are looked
/// up again, the new default's first. Answers how the project is connected
/// now.
pub(crate) async fn set_default_workspace(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Response {
    let (project, _) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let workspace_id = body
        .get("workspaceId")
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    if workspace_id.is_empty() {
        return json_error_response(StatusCode::BAD_REQUEST, CHOOSE_A_WORKSPACE);
    }
    let Some(pool) = state.store.pg_pool() else {
        return json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED);
    };
    let connection = match connected(state, pool, project).await {
        Ok(connection) => connection,
        Err(refused) => return refused,
    };
    let slack = slack_client(state);
    let mut organization = match organization::get_of_connection(
        pool,
        &slack,
        project,
        &connection.workspace_project_id,
        &connection.auth_token,
        &connection.misc_data,
        false,
    )
    .await
    {
        Some(organization) => organization,
        None => return json_error_response(StatusCode::BAD_REQUEST, ONE_WORKSPACE),
    };
    let is_listed = |org: &OrganizationConnection| {
        org.workspaces
            .iter()
            .any(|workspace| workspace.id == workspace_id)
    };
    // Added to it since Slack listed them: asked again, once.
    if !is_listed(&organization) {
        if let Some(refreshed) = organization::get_of_connection(
            pool,
            &slack,
            project,
            &connection.workspace_project_id,
            &connection.auth_token,
            &connection.misc_data,
            true,
        )
        .await
        {
            organization = refreshed;
        }
    }
    if !is_listed(&organization) {
        return json_error_response(StatusCode::BAD_REQUEST, WORKSPACE_NOT_ADDED);
    }
    let update = organization::SlackOrganizationUpdate {
        default_workspace_id: Some(workspace_id.to_owned()),
        ..organization::SlackOrganizationUpdate::default()
    };
    if let Err(error) = organization::update_slack_organization(
        pool,
        project,
        &connection.workspace_project_id,
        &update,
    )
    .await
    {
        return unavailable(&error);
    }
    match read_connection(state, pool, project).await {
        Ok(Some(connection)) => {
            Json(describe_connection(state, pool, project, &connection, false).await)
                .into_response()
        }
        Ok(None) => json_error_response(StatusCode::BAD_REQUEST, NOT_CONNECTED),
        Err(error) => unavailable(&error),
    }
}

// ---------------------------------------------------------------------------
// POST /slack/channels/test (`sendTestNotificationToDestination`)
// ---------------------------------------------------------------------------

/// What reads and writes as OneUptime: the server's, with every table's
/// hooks, else one of the store's database.
fn service(state: &PlatformDomainState, pool: &PgPool) -> Arc<PgService> {
    state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)))
}

/// The test notification's Markdown (`getTestNotificationMarkdown`): it names
/// the project and the person who sent it, so whoever reads it in a shared
/// channel knows where it came from. Either is left out when it cannot be
/// read; that never stops the send.
async fn test_message(
    state: &PlatformDomainState,
    pool: &PgPool,
    project: Uuid,
    user: Uuid,
) -> String {
    let project_name = sqlx::query_scalar::<_, Option<String>>(
        r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .fetch_optional(pool)
    .await
    .unwrap_or_else(|error| {
        tracing::error!(error = %error, "the project's name could not be read for a test notification");
        None
    })
    .flatten()
    .map(|name| js_trim(&name).to_owned())
    .unwrap_or_default();
    let dashboard = DashboardUrl::new(
        state.config.http_protocol.trim_end_matches("://") == "https",
        state.config.host.trim(),
    );
    let person = user_markdown(
        &service(state, pool),
        &dashboard,
        &user.to_string(),
        Some(&project.to_string()),
    )
    .await
    .unwrap_or_else(|error| {
        tracing::error!(error = %error, "the sender could not be read for a test notification");
        MarkdownText::default()
    });
    let from_project = if project_name.is_empty() {
        MarkdownText::default()
    } else {
        FeedMarkdown::template(
            &[" from the OneUptime project **", "**"],
            &[MarkdownArg::Text(&project_name)],
        )
    };
    let by_person = if person.is_empty() {
        MarkdownText::default()
    } else {
        FeedMarkdown::template(&[" by ", ""], &[MarkdownArg::Markdown(&person)])
    };
    FeedMarkdown::template(
        &[
            "**Test notification from OneUptime**\n\nThis is a test notification sent",
            "",
            ". If you can see this message, OneUptime can post notifications to this ",
            ". No action is needed.",
        ],
        &[
            MarkdownArg::Markdown(&from_project),
            MarkdownArg::Markdown(&by_person),
            MarkdownArg::Text("channel"),
        ],
    )
    .into_string()
}

/// A row of Notification Logs about the test (`logTestSendFailures`, and the
/// success `sendTestNotificationToDestination` writes): what became of it in
/// a channel. One that cannot be written is logged; it never changes what
/// the test came to.
struct TestLog<'a> {
    project: Uuid,
    user: Uuid,
    channel_id: &'a str,
    channel_name: &'a str,
    thread_id: Option<&'a str>,
    message: &'a str,
    outcome: Result<(), &'a str>,
}

async fn write_test_log(state: &PlatformDomainState, pool: &PgPool, log: TestLog<'_>) {
    let Some(table) = find_table("WorkspaceNotificationLog") else {
        return;
    };
    let (status, status_message) = match log.outcome {
        Ok(()) => ("Success", TEST_SENT.to_owned()),
        Err(error) => (
            "Error",
            (if error.is_empty() { SEND_FAILED } else { error })
                .chars()
                .take(MAX_STATUS_MESSAGE_LENGTH)
                .collect(),
        ),
    };
    let mut row = Map::new();
    row.insert("projectId".into(), json!(log.project.to_string()));
    row.insert("workspaceType".into(), json!(WorkspaceType::Slack.as_str()));
    row.insert("channelId".into(), json!(log.channel_id));
    row.insert("channelName".into(), json!(log.channel_name));
    if let Some(thread_id) = log.thread_id {
        row.insert("threadId".into(), json!(thread_id));
    }
    row.insert("message".into(), json!(log.message));
    row.insert("status".into(), json!(status));
    row.insert("statusMessage".into(), json!(status_message));
    row.insert("userId".into(), json!(log.user.to_string()));
    row.insert("actionType".into(), json!("SendMessage"));
    if let Err(error) = service(state, pool)
        .create(table, row, &InteractionProps::root(), Vec::new())
        .await
    {
        tracing::error!(project_id = %log.project, error = %error, "a test notification could not be written in Notification Logs");
    }
}

/// A Slack channel in a sentence (`getTestDestinationLabel`): `#name`, or
/// `#id` when its name is not known.
fn channel_label(name: &str, id: &str) -> String {
    let name = js_trim(name);
    format!("#{}", if name.is_empty() { id } else { name })
}

/// `POST /slack/channels/test` ("Send Test" beside each channel): a test
/// notification, posted in the channel `{ channelId }` as the project's bot,
/// the way real notifications are posted - so a success says a notification
/// there would land, and a failure says what Slack refused. What became of
/// it is written in Notification Logs. Answers nothing more.
pub(crate) async fn send_test(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    body: &Value,
) -> Response {
    let (project, user) = match caller_ids(headers) {
        Ok(ids) => ids,
        Err(refused) => return refused,
    };
    let refused = |reason: &str| json_error_response(StatusCode::BAD_REQUEST, reason);
    // Validated before anything is read, sent or written.
    let channel_id = body
        .get("channelId")
        .and_then(Value::as_str)
        .map(js_trim)
        .unwrap_or_default();
    if channel_id.is_empty() {
        return refused(TEST_NO_DESTINATION);
    }
    if !is_slack_channel_id(channel_id) {
        return refused(TEST_INVALID_CHANNEL);
    }
    let Some(pool) = state.store.pg_pool() else {
        return refused(TEST_NOT_CONNECTED);
    };
    match read_connection(state, pool, project).await {
        Ok(Some(connection)) if !connection.auth_token.is_empty() => {}
        Ok(_) => return refused(TEST_NOT_CONNECTED),
        Err(error) => return unavailable(&error),
    }
    let message = test_message(state, pool, project, user).await;
    let blocks = [PostBlock::Markdown(message.clone())];
    let channel_ids = [channel_id.to_owned()];
    let mut post = BotPost::new(WorkspaceType::Slack, &blocks);
    post.channel_ids = &channel_ids;
    let BotPostResponse {
        threads, errors, ..
    } = bot_posts(state, pool).post(project, &post).await;
    if let Some(first) = errors.first() {
        for error in &errors {
            write_test_log(
                state,
                pool,
                TestLog {
                    project,
                    user,
                    channel_id: &error.channel_id,
                    channel_name: &error.channel_name,
                    thread_id: None,
                    message: &message,
                    outcome: Err(&error.error),
                },
            )
            .await;
        }
        let reasons: Vec<&str> = errors.iter().map(|error| error.error.as_str()).collect();
        let said = format!(
            "Could not send the test notification to {}. {}",
            channel_label(&first.channel_name, channel_id),
            reasons.join("; ")
        );
        return refused(said.trim());
    }
    // Nothing posted and nothing refused: a connection OneUptime cannot post
    // with, which a green result would hide.
    let Some(thread) = threads.first() else {
        let reason = format!(
            "OneUptime could not send the test notification to {}. Please reconnect Slack from Project Settings and try again.",
            channel_label("", channel_id)
        );
        write_test_log(
            state,
            pool,
            TestLog {
                project,
                user,
                channel_id,
                channel_name: channel_id,
                thread_id: None,
                message: &message,
                outcome: Err(&reason),
            },
        )
        .await;
        return refused(&reason);
    };
    write_test_log(
        state,
        pool,
        TestLog {
            project,
            user,
            channel_id: &thread.channel_id,
            channel_name: &thread.channel_name,
            thread_id: Some(&thread.thread_id),
            message: &message,
            outcome: Ok(()),
        },
    )
    .await;
    Json(json!({})).into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::PlatformConfig;
    use axum::http::HeaderMap;
    use axum::routing::{get, post};
    use axum::Router;
    use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
    use std::sync::atomic::{AtomicUsize, Ordering};

    #[test]
    fn the_editors_map_is_kept_by_lower_cased_name_without_blank_rows() {
        let cache = parse_channel_cache_input(
            Some(&json!({
                " Incident-Updates ": " C0INCIDENT1 ",
                "general": "C0123456789",
                "": "C0EMPTYNAME",
                "no-id": "   ",
            })),
            "2026-12-19T00:00:00.000Z",
        );
        assert_eq!(
            cache,
            Ok(json!({
                "incident-updates": {
                    "id": "C0INCIDENT1",
                    "name": "Incident-Updates",
                    "lastUpdated": "2026-12-19T00:00:00.000Z",
                },
                "general": {
                    "id": "C0123456789",
                    "name": "general",
                    "lastUpdated": "2026-12-19T00:00:00.000Z",
                },
            })
            .as_object()
            .cloned()
            .unwrap_or_default())
        );
        assert_eq!(
            parse_channel_cache_input(Some(&json!({})), "t"),
            Ok(Map::new())
        );
    }

    #[test]
    fn what_is_no_channel_list_is_refused_in_nodes_words() {
        for (input, said) in [
            (None, CHANNELS_NOT_A_MAP.to_owned()),
            (Some(json!([["general", "C01"]])), CHANNELS_NOT_A_MAP.to_owned()),
            (Some(json!("general=C01")), CHANNELS_NOT_A_MAP.to_owned()),
            (Some(json!(null)), CHANNELS_NOT_A_MAP.to_owned()),
            (
                Some(json!({ "general": { "id": "C01" } })),
                "The channel ID for \"general\" must be a string.".to_owned(),
            ),
            (
                Some(json!({ "general": "https://attacker.example.com/" })),
                "\"https://attacker.example.com/\" is not a valid Slack channel ID (for example C0123456789).".to_owned(),
            ),
            (
                Some(json!({ "a".repeat(256): "C01" })),
                format!("\"{}\" is not a valid channel name.", "a".repeat(256)),
            ),
            (
                Some(json!({ "__proto__": "C01" })),
                "\"__proto__\" is not a valid channel name.".to_owned(),
            ),
            (
                Some(json!({ "Constructor": "C01" })),
                "\"Constructor\" is not a valid channel name.".to_owned(),
            ),
        ] {
            assert_eq!(
                parse_channel_cache_input(input.as_ref(), "t"),
                Err(said),
                "{input:?}"
            );
        }
        // Counted as JavaScript counts a name: 255 code units fit, 128 emoji do not.
        assert!(parse_channel_cache_input(Some(&json!({ "a".repeat(255): "C01" })), "t").is_ok());
        assert!(
            parse_channel_cache_input(Some(&json!({ "\u{1f600}".repeat(128): "C01" })), "t")
                .is_err()
        );
    }

    #[test]
    fn a_slack_channel_id_is_up_to_64_letters_and_digits() {
        assert!(is_slack_channel_id("C0123456789"));
        assert!(is_slack_channel_id(&"C".repeat(64)));
        assert!(!is_slack_channel_id(&"C".repeat(65)));
        assert!(!is_slack_channel_id(""));
        assert!(!is_slack_channel_id("C01-23"));
        assert!(!is_slack_channel_id("C01/../x"));
    }

    #[test]
    fn a_channel_is_named_by_its_name_else_its_id() {
        assert_eq!(channel_label(" ops ", "C1"), "#ops");
        assert_eq!(channel_label("  ", "C1"), "#C1");
    }

    #[test]
    fn stored_values_are_true_as_javascript_takes_them() {
        assert!(!is_truthy(None));
        assert!(!is_truthy(Some(&json!(null))));
        assert!(!is_truthy(Some(&json!(""))));
        assert!(!is_truthy(Some(&json!(0))));
        assert!(!is_truthy(Some(&json!(false))));
        assert!(is_truthy(Some(&json!({}))));
        assert!(is_truthy(Some(&json!("E1"))));
        assert_eq!(text_of(Some(&json!("  hi  "))), "hi");
        assert_eq!(text_of(Some(&json!(42))), "");
        assert_eq!(
            unavailable(&sqlx::Error::RowNotFound).status(),
            StatusCode::INTERNAL_SERVER_ERROR
        );
        let org = OrganizationConnection {
            enterprise_id: "E1".into(),
            enterprise_name: "Acme Org".into(),
            workspaces: vec![OrganizationWorkspace {
                id: "T2".into(),
                name: "Two".into(),
            }],
            default_workspace_id: Some("T1".into()),
            removed_workspaces: Vec::new(),
            workspaces_read_at: None,
        };
        assert_eq!(
            workspace_ids_to_search(&org),
            vec!["T1".to_string(), "T2".to_string()]
        );
    }

    #[tokio::test]
    async fn live_pg_slack_settings_routes_and_test_notifications_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };

        let project_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let token_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Slack Test Project', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("slk-proj-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "slug", "email", "isEmailVerified", "createdAt", "updatedAt")
               VALUES ($1, 1, 'Slack Admin', $2, $3, true, NOW(), NOW())"#,
        )
        .bind(user_id)
        .bind(format!("slk-u-{}", user_id.simple()))
        .bind(format!("slk-u-{}@example.test", user_id.simple()))
        .execute(&pool)
        .await?;

        // Mock Slack Web API server: serves team.info, conversations.list, conversations.info,
        // conversations.join, chat.postMessage (fail then ok)
        let post_calls = Arc::new(AtomicUsize::new(0));
        let post_calls_srv = Arc::clone(&post_calls);
        let team_info_handler = || async {
            Json(json!({ "ok": true, "team": { "id": "T100", "enterprise_id": "E100" } }))
        };
        let conv_list_handler = || async {
            Json(json!({
                "ok": true,
                "channels": [
                    { "id": "C01234567", "name": "alerts", "is_archived": false }
                ],
                "response_metadata": { "next_cursor": "" }
            }))
        };
        let conv_info_handler = || async {
            Json(json!({
                "ok": true,
                "channel": { "id": "C01234567", "name": "alerts", "is_member": true }
            }))
        };
        let conv_members_handler = || async {
            Json(json!({
                "ok": true,
                "members": ["UBOT1"],
                "response_metadata": { "next_cursor": "" }
            }))
        };
        let app = Router::new()
            .route("/team.info", get(team_info_handler).post(team_info_handler))
            .route(
                "/conversations.list",
                get(conv_list_handler).post(conv_list_handler),
            )
            .route(
                "/conversations.info",
                get(conv_info_handler).post(conv_info_handler),
            )
            .route(
                "/conversations.members",
                get(conv_members_handler).post(conv_members_handler),
            )
            .route(
                "/conversations.join",
                post(|| async { Json(json!({ "ok": true })) }),
            )
            .route(
                "/chat.postMessage",
                post(move || {
                    let calls = Arc::clone(&post_calls_srv);
                    async move {
                        let n = calls.fetch_add(1, Ordering::SeqCst);
                        if n == 0 {
                            Json(json!({ "ok": false, "error": "channel_not_found" }))
                        } else {
                            Json(json!({ "ok": true, "channel": "C01234567", "ts": "1700000000.000100" }))
                        }
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        let mock_origin = format!("http://{addr}/");

        // Build state without PG first for no-pool branches
        let in_mem = PlatformDomainState::in_memory();
        let caller_hdrs = RequestHeaders::for_test(
            HeaderMap::new(),
            Some(crate::state::CallerPrincipal {
                kind: crate::state::CredentialKind::HumanSession,
                user_id: Some(user_id.to_string()),
                user_name: Some("Slack Admin".into()),
                project_id: Some(project_id.to_string()),
                permissions: std::collections::HashSet::from(["ProjectOwner".to_string()]),
                project_wide_permissions: std::collections::HashSet::from([
                    "ProjectOwner".to_string()
                ]),
                blocked_permissions: std::collections::HashSet::new(),
                label_blocked_permissions: std::collections::HashSet::new(),
                is_master_admin: false,
                is_project_member: true,
                is_read_only: false,
            }),
            InteractionProps::root(),
        );
        assert_eq!(
            send_test(&in_mem, &caller_hdrs, &json!({})).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send_test(&in_mem, &caller_hdrs, &json!({ "channelId": "bad-id!" }))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            send_test(&in_mem, &caller_hdrs, &json!({ "channelId": "C01234567" }))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            workspaces(&in_mem, &caller_hdrs, false).await.status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            set_default_workspace(&in_mem, &caller_hdrs, &json!({}))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            set_default_workspace(&in_mem, &caller_hdrs, &json!({ "workspaceId": "T1" }))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );

        // Now wire live PG state + mock Slack client + mock WorkspaceBotPosts
        let cfg = PlatformConfig::default();
        let enc_secret = cfg.encryption_secret.clone();
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
        let mut state = PlatformDomainState::with_components(
            cfg,
            pg_store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
            in_mem.health_probe.clone(),
        );
        state.slack_connect.api_origin = mock_origin.clone();
        let svc = Arc::new(dashboard_pg_service(&pool, &state));
        state = state.with_workspace_bot_posts(
            WorkspaceBotPosts::new(pool.clone(), svc)
                .with_slack_client(SlackClient::new(&mock_origin, false)),
        );

        // Before token seeded -> NOT_CONNECTED
        assert_eq!(
            send_test(&state, &caller_hdrs, &json!({ "channelId": "C01234567" }))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );

        // Seed WorkspaceProjectAuthToken for Slack
        let enc_token = ou_crypto::encrypt("xoxb-test-token", &enc_secret);
        sqlx::query(
            r#"INSERT INTO "WorkspaceProjectAuthToken"
                 ("_id", "version", "projectId", "workspaceType", "workspaceProjectId", "authToken", "miscData", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Slack', 'T100', $3, '{"botUserId":"UBOT1"}'::jsonb, NOW(), NOW())"#,
        )
        .bind(token_id)
        .bind(project_id)
        .bind(&enc_token)
        .execute(&pool)
        .await?;

        // workspaces() discovers enterpriseId via team.info and stores it
        let ws_resp = workspaces(&state, &caller_hdrs, false).await;
        assert_eq!(ws_resp.status(), StatusCode::OK);

        // set_default_workspace on single-workspace install -> 400 ONE_WORKSPACE
        assert_eq!(
            set_default_workspace(&state, &caller_hdrs, &json!({ "workspaceId": "T100" }))
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );

        // replace_channel_cache + channels + channel_cache
        assert_eq!(
            replace_channel_cache(
                &state,
                &caller_hdrs,
                &json!({ "channels": { "alerts": "C01234567" } })
            )
            .await
            .status(),
            StatusCode::OK
        );
        assert_eq!(
            channels(&state, &caller_hdrs).await.status(),
            StatusCode::OK
        );
        assert_eq!(
            channel_cache(&state, &caller_hdrs).await.status(),
            StatusCode::OK
        );

        // send_test call 1: mock Slack returns channel_not_found -> 400 + Error WorkspaceNotificationLog
        let err_resp = send_test(&state, &caller_hdrs, &json!({ "channelId": "C01234567" })).await;
        assert_eq!(err_resp.status(), StatusCode::BAD_REQUEST);

        // send_test call 2: mock Slack returns ok -> 200 + Success WorkspaceNotificationLog
        let ok_resp = send_test(&state, &caller_hdrs, &json!({ "channelId": "C01234567" })).await;
        assert_eq!(ok_resp.status(), StatusCode::OK);

        let log_count: i64 = sqlx::query_scalar(
            r#"SELECT COUNT(*) FROM "WorkspaceNotificationLog" WHERE "projectId" = $1"#,
        )
        .bind(project_id)
        .fetch_one(&pool)
        .await?;
        assert!(log_count >= 2);

        server.abort();
        Ok(())
    }
}
