//! The Dashboard's workspace routes beside the CRUD of the workspace models
//! (#14411), as Node's `WorkspaceChannelLinkAPI`, `WorkspaceNotificationRuleAPI`,
//! `WorkspaceNotificationSummaryAPI`, `WorkspaceAskToConnectAPI`,
//! and `WorkspaceChannelMembersAPI` served them (the on-call schedules' user
//! groups are [`crate::workspace_user_group_routes`]'s):
//!
//! - `GET /workspace-channel-link/:recordType/:recordId`: the links behind
//!   a record's "Open in Slack", "Open in Microsoft Teams", "Open in
//!   Mattermost" and "Open in Matrix" buttons (`WorkspaceChannelLinks`);
//! - `GET /workspace-notification-rule/number-prefixes`: the project's
//!   number prefixes, for the rule form's channel name preview;
//! - `GET /workspace-ask-to-connect/:workspaceType`: how many members the
//!   project has, how many connected their Slack or Microsoft Teams
//!   account, and how the last ask of them all went (`WorkspaceAskToConnect`);
//! - `POST /workspace-ask-to-connect/:workspaceType`: asks every member who
//!   has not connected to connect, by a direct message from the bot;
//! - `POST /workspace-notification-summary/test/:id` ("Send Test Now"):
//!   posts a summary in its channels at once ([`SummarySender`]);
//! - `POST /workspace-notification-rule/test/:id` ("Test Rule"): posts a
//!   test message where a rule posts, opening its channel first when it
//!   opens one for each record ([`ou_notifications::test_rule`]).
//!
//! The rest of these routes are not served yet. Each refuses first as
//! Node's route refuses a caller it would not let through, then says it is
//! not served ([`crate::unserved`]): who is in a record's channels and
//! adding people to them.

use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::state::PlatformDomainState;
use crate::unserved::{first_refusal, Check, Envelope, Permissions};
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use ou_cache::CacheBackend;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{find_table, PlanType};
use ou_notifications::teams::MicrosoftTeamsCloud;
use ou_notifications::workspace_ask_to_connect::{AskError, AskWorkspace, WorkspaceAskToConnect};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::{test_rule, RuleTestError};
use ou_wire::ExceptionCode;
use ou_workers::workspace_summary::{SummarySendError, SummarySender};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use url::Url;
use uuid::Uuid;

/// The routes, relative to `/api`.
pub fn routes() -> Router<Arc<PlatformDomainState>> {
    Router::new()
        .route(
            "/workspace-channel-link/{recordType}/{recordId}",
            get(channel_links),
        )
        .route(
            "/workspace-notification-rule/number-prefixes",
            get(rule_number_prefixes),
        )
        .route(
            "/workspace-notification-rule/test/{workspaceNotifcationRuleId}",
            post(rule_test),
        )
        .route(
            "/workspace-notification-summary/test/{workspaceNotificationSummaryId}",
            post(summary_test),
        )
        .route(
            "/workspace-ask-to-connect/{workspaceType}",
            get(ask_to_connect_status).post(ask_to_connect_start),
        )
        .route(
            "/workspace-channel-members/{recordType}/{recordId}",
            get(channel_members),
        )
        .route(
            "/workspace-channel-members/{recordType}/{recordId}/add",
            post(channel_members_add),
        )
}

/// An exception a route throws, as Express's error handler answers it.
fn thrown(code: ExceptionCode, message: impl Into<String>) -> Response {
    PlatformError::Thrown {
        code,
        message: message.into(),
    }
    .into_response()
}

/// Node's `ObjectID.isValidUUID`: the hyphenated form, in either case.
fn is_object_id(value: &str) -> bool {
    value.len() == 36
        && value.char_indices().all(|(at, c)| match at {
            8 | 13 | 18 | 23 => c == '-',
            _ => c.is_ascii_hexdigit(),
        })
}

/// What a stored JSON value names as text (`readStoredText`): a string,
/// trimmed; anything else names nothing.
fn stored_text(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).map_or("", str::trim)
}

// ============================================================================
// The records whose pages show their own channels
// ============================================================================

/// The record kinds whose pages show their own channels
/// (`WorkspaceChannelRecordType`), in Node's order.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChannelRecordType {
    /// `incident`.
    Incident,
    /// `alert`.
    Alert,
    /// `incident-episode`.
    IncidentEpisode,
    /// `alert-episode`.
    AlertEpisode,
    /// `scheduled-maintenance`.
    ScheduledMaintenance,
}

impl ChannelRecordType {
    /// Every kind, in Node's order.
    pub const ALL: [Self; 5] = [
        Self::Incident,
        Self::Alert,
        Self::IncidentEpisode,
        Self::AlertEpisode,
        Self::ScheduledMaintenance,
    ];

    /// The kind a path names (`WorkspaceChannelLinkUtil.isRecordType`).
    pub fn parse(value: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|kind| kind.as_str() == value)
    }

    /// The kind, as a path names it.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Incident => "incident",
            Self::Alert => "alert",
            Self::IncidentEpisode => "incident-episode",
            Self::AlertEpisode => "alert-episode",
            Self::ScheduledMaintenance => "scheduled-maintenance",
        }
    }

    /// The table its records are kept in.
    pub const fn table(self) -> &'static str {
        match self {
            Self::Incident => "Incident",
            Self::Alert => "Alert",
            Self::IncidentEpisode => "IncidentEpisode",
            Self::AlertEpisode => "AlertEpisode",
            Self::ScheduledMaintenance => "ScheduledMaintenance",
        }
    }

    /// The product its records are of (`PRODUCT_OF_WORKSPACE_CHANNEL_RECORD_TYPE`).
    pub const fn product(self) -> ProductKey {
        match self {
            Self::Incident | Self::IncidentEpisode => ProductKey::Incidents,
            Self::Alert | Self::AlertEpisode => ProductKey::Alerts,
            Self::ScheduledMaintenance => ProductKey::ScheduledMaintenance,
        }
    }
}

/// What a path naming no record kind is refused with.
fn unknown_record_type() -> String {
    let kinds: Vec<&str> = ChannelRecordType::ALL
        .iter()
        .map(|kind| kind.as_str())
        .collect();
    format!("Unknown record type. Use one of: {}.", kinds.join(", "))
}

// ============================================================================
// GET /workspace-channel-link/:recordType/:recordId
// ============================================================================

/// What the route asks of its caller before it reads the path:
/// `UserMiddleware.requireUserAuthentication`, then `assertTenantScoped`.
static CHANNEL_LINK_CHECKS: &[Check] = &[Check::SignedIn, Check::TenantScoped];

/// What a record the caller cannot read, or that is not there, is answered with.
pub const RECORD_NOT_FOUND: &str = "This record was not found.";

/// A link to one of a record's own channels (`WorkspaceChannelLink`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkspaceChannelLink {
    /// `Slack`, `MicrosoftTeams`, `Mattermost` or `Matrix`.
    pub workspace_type: &'static str,
    /// The channel's name as the record stored it.
    pub channel_name: String,
    /// Opens the channel.
    pub url: String,
}

/// The workspaces whose channels get links, in the order they are listed.
const LINKED_WORKSPACES: [&str; 4] = ["Slack", "MicrosoftTeams", "Mattermost", "Matrix"];

/// The links behind a record's "Open in ..." buttons:
/// `{ links: [{ workspaceType, channelName, url }] }`, empty when the
/// record has no channel of its own. The record is read with the caller's
/// own permissions first, so a private incident's channel is no easier to
/// find than the incident; then its channels and the project's connections
/// are read as OneUptime.
async fn channel_links(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        CHANNEL_LINK_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let Some(record_type) = ChannelRecordType::parse(&record_type) else {
        return thrown(ExceptionCode::BadDataException, unknown_record_type());
    };
    if !is_object_id(&record_id) {
        return thrown(
            ExceptionCode::BadDataException,
            "The record id is not a valid id.",
        );
    }
    match read_channel_links(&state, &headers, record_type, &record_id).await {
        Ok(links) => no_cache_json(json!({ "links": links })),
        Err(refused) => refused.into_response(),
    }
}

/// A record the caller can read, as the page names it.
struct ReadableRecord<'a> {
    pool: &'a PgPool,
    record_type: ChannelRecordType,
    id: Uuid,
    project_id: Uuid,
}

/// The record, read with the caller's own permissions - Node's
/// `findOneById` with the caller's props: a record of another project, a
/// private one the caller is not let into, or none at all is not found.
async fn read_record_as_caller<'a>(
    state: &'a PlatformDomainState,
    headers: &RequestHeaders,
    record_type: ChannelRecordType,
    record_id: &str,
) -> Result<ReadableRecord<'a>, PlatformError> {
    let not_found = || PlatformError::Thrown {
        code: ExceptionCode::NotFoundException,
        message: RECORD_NOT_FOUND.to_string(),
    };
    let props = headers.props()?.clone();
    let (Some(pool), Some(table), Ok(id)) = (
        state.store.pg_pool(),
        find_table(record_type.table()),
        Uuid::parse_str(record_id),
    ) else {
        return Err(not_found());
    };
    let service = dashboard_pg_service(pool, state);
    let mut select = Map::new();
    select.insert("_id".to_string(), Value::Bool(true));
    select.insert("projectId".to_string(), Value::Bool(true));
    let record = service
        .find_one_by_id(table, id, Some(&select), &props)
        .await
        .map_err(|err| PlatformError::Thrown {
            code: err.exception_code(),
            message: err.to_string(),
        })?;
    let project_id = record
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(ou_db_pg::relation_id::read)
        .and_then(|project| Uuid::parse_str(&project).ok())
        .ok_or_else(not_found)?;
    Ok(ReadableRecord {
        pool,
        record_type,
        id,
        project_id,
    })
}

/// The record, read with the caller's permissions, then its channels'
/// links (`WorkspaceChannelLinks.getLinks`).
async fn read_channel_links(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record_type: ChannelRecordType,
    record_id: &str,
) -> Result<Vec<WorkspaceChannelLink>, PlatformError> {
    let record = read_record_as_caller(state, headers, record_type, record_id).await?;
    let channels = read_record_channels(record.pool, record.record_type, record.id).await?;
    if channels.is_empty() {
        return Ok(Vec::new());
    }
    Ok(build_channel_links(record.pool, record.project_id, &channels).await)
}

/// The channels a workspace notification rule created for the record
/// (`postUpdatesToWorkspaceChannels`), read as OneUptime. What is not a
/// list holds none.
async fn read_record_channels(
    pool: &PgPool,
    record_type: ChannelRecordType,
    id: Uuid,
) -> Result<Vec<Value>, PlatformError> {
    // The table is one of five names of this file's own.
    let sql = format!(
        r#"SELECT "postUpdatesToWorkspaceChannels" FROM "{}" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        record_type.table()
    );
    let stored: Option<Option<Value>> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(id)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok(match stored.flatten() {
        Some(Value::Array(channels)) => channels,
        _ => Vec::new(),
    })
}

/// A project's connection to a workspace, as `getProjectAuth` reads it:
/// the newest of that workspace.
#[derive(Debug, Clone, Default)]
struct ProjectConnection {
    workspace_project_id: String,
    misc_data: Value,
}

impl ProjectConnection {
    /// What `miscData` holds under `key`, as text.
    fn misc(&self, key: &str) -> &str {
        stored_text(self.misc_data.get(key))
    }

    /// `miscData[key] || workspaceProjectId`, or none.
    fn misc_or_workspace_project_id(&self, key: &str) -> Option<String> {
        [self.misc(key), self.workspace_project_id.as_str()]
            .into_iter()
            .find(|value| !value.is_empty())
            .map(str::to_string)
    }
}

/// The project's connection to `workspace_type`, if any. A connection that
/// cannot be read is none, as Node logs it and goes on.
async fn project_connection(
    pool: &PgPool,
    project_id: Uuid,
    workspace_type: &str,
) -> Option<ProjectConnection> {
    let row = sqlx::query(
        r#"SELECT "workspaceProjectId", "miscData"
           FROM "WorkspaceProjectAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "deletedAt" IS NULL
           ORDER BY "createdAt" DESC
           LIMIT 1"#,
    )
    .bind(project_id)
    .bind(workspace_type)
    .fetch_optional(pool)
    .await
    .map_err(
        |err| tracing::error!(error = %err, "Could not read a project's workspace connection."),
    )
    .ok()??;
    Some(ProjectConnection {
        workspace_project_id: row
            .try_get::<Option<String>, _>("workspaceProjectId")
            .ok()
            .flatten()
            .unwrap_or_default(),
        misc_data: row
            .try_get::<Option<Value>, _>("miscData")
            .ok()
            .flatten()
            .unwrap_or(Value::Null),
    })
}

/// A connection whose `miscData` holds something: the Mattermost and
/// Matrix links are built on it, and are none without it.
fn with_misc_data(connection: Option<ProjectConnection>) -> Option<ProjectConnection> {
    connection.filter(|connection| !connection.misc_data.is_null())
}

/// The links to `channels` (`WorkspaceChannelLinks.buildLinks`): Slack's,
/// then Microsoft Teams', Mattermost's and Matrix's, each in the order the
/// record got them, each address once. A channel whose link cannot be
/// built - its workspace disconnected since, an id of the wrong shape - is
/// left out rather than offered as a button that goes nowhere.
pub async fn build_channel_links(
    pool: &PgPool,
    project_id: Uuid,
    channels: &[Value],
) -> Vec<WorkspaceChannelLink> {
    let channels: Vec<&Map<String, Value>> = channels.iter().filter_map(Value::as_object).collect();
    let has = |workspace_type: &str| {
        channels.iter().any(|channel| {
            channel.get("workspaceType").and_then(Value::as_str) == Some(workspace_type)
        })
    };
    let slack_team_id = if has("Slack") {
        project_connection(pool, project_id, "Slack")
            .await
            .and_then(|connection| connection.misc_or_workspace_project_id("teamId"))
    } else {
        None
    };
    let teams_tenant_id = if has("MicrosoftTeams") {
        project_connection(pool, project_id, "MicrosoftTeams")
            .await
            .and_then(|connection| connection.misc_or_workspace_project_id("tenantId"))
    } else {
        None
    };
    let mattermost = if has("Mattermost") {
        with_misc_data(project_connection(pool, project_id, "Mattermost").await)
    } else {
        None
    };
    let matrix = if has("Matrix") {
        with_misc_data(project_connection(pool, project_id, "Matrix").await)
    } else {
        None
    };
    let connections = Connections {
        slack_team_id,
        teams_tenant_id,
        teams_web_origin: teams_web_origin(),
        mattermost,
        matrix,
    };

    let mut links = Vec::new();
    let mut seen_urls: HashSet<String> = HashSet::new();
    for workspace_type in LINKED_WORKSPACES {
        for channel in &channels {
            if channel.get("workspaceType").and_then(Value::as_str) != Some(workspace_type) {
                continue;
            }
            let Some(url) = connections.channel_url(workspace_type, channel) else {
                continue;
            };
            if !seen_urls.insert(url.clone()) {
                continue;
            }
            links.push(WorkspaceChannelLink {
                workspace_type,
                channel_name: stored_text(channel.get("name")).to_string(),
                url,
            });
        }
    }
    links
}

/// What the links of a record's channels are built on: the project's
/// connections.
struct Connections {
    slack_team_id: Option<String>,
    teams_tenant_id: Option<String>,
    teams_web_origin: &'static str,
    mattermost: Option<ProjectConnection>,
    matrix: Option<ProjectConnection>,
}

impl Connections {
    /// The address of `channel` of `workspace_type`, if one can be built.
    fn channel_url(&self, workspace_type: &str, channel: &Map<String, Value>) -> Option<String> {
        let field = |key: &str| stored_text(channel.get(key));
        match workspace_type {
            "Slack" => slack_channel_url(self.slack_team_id.as_deref()?, field("id")),
            "MicrosoftTeams" => teams_channel_url(
                self.teams_tenant_id.as_deref().unwrap_or_default(),
                field("teamId"),
                field("id"),
                field("name"),
                self.teams_web_origin,
            ),
            "Matrix" => {
                let matrix = self.matrix.as_ref()?;
                matrix_channel_url(
                    field("id"),
                    Some(matrix.misc("homeserverUrl")),
                    Some(matrix.misc("webClientUrl")),
                )
            }
            _ => {
                let mattermost = self.mattermost.as_ref()?;
                mattermost_channel_url(
                    mattermost.misc("serverUrl"),
                    &mattermost_team_name_of_channel(
                        &mattermost.workspace_project_id,
                        &mattermost.misc_data,
                        field("teamId"),
                    ),
                    field("name"),
                )
            }
        }
    }
}

/// Teams on the web of the Microsoft cloud this server is set up for
/// (`MicrosoftTeamsHosts.getTeamsWebOrigin`): the commercial cloud's for
/// none, or for one it does not know.
fn teams_web_origin() -> &'static str {
    let setting = std::env::var("MICROSOFT_TEAMS_CLOUD").ok();
    MicrosoftTeamsCloud::parse(setting.as_deref())
        .unwrap_or(MicrosoftTeamsCloud::Commercial)
        .hosts()
        .teams_web_origin
}

/// `SLACK_ID_PATTERN`: `^[A-Z0-9]{2,32}$`.
fn is_slack_id(value: &str) -> bool {
    (2..=32).contains(&value.len())
        && value
            .bytes()
            .all(|byte| byte.is_ascii_uppercase() || byte.is_ascii_digit())
}

/// A Microsoft Entra id, a team's or a tenant's: a GUID.
fn is_microsoft_id(value: &str) -> bool {
    is_object_id(value)
}

/// A Microsoft Teams channel id: `19:<letters, digits, ., _, ->@thread.tacv2`
/// (or `.skype` for older teams).
fn is_teams_channel_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix("19:") else {
        return false;
    };
    let Some((name, thread)) = rest.rsplit_once('@') else {
        return false;
    };
    (1..=200).contains(&name.len())
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
        && (thread == "thread.tacv2" || thread == "thread.skype")
}

/// A Mattermost team's or channel's name in addresses:
/// `^[a-z0-9_-]{1,64}$` (`MATTERMOST_NAME_PATTERN`).
fn is_mattermost_name(value: &str) -> bool {
    (1..=64).contains(&value.len())
        && value.bytes().all(|byte| {
            byte.is_ascii_lowercase() || byte.is_ascii_digit() || matches!(byte, b'_' | b'-')
        })
}

/// A Mattermost id: `^[a-z0-9]{26}$`.
fn is_mattermost_id(value: &str) -> bool {
    value.len() == 26
        && value
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit())
}

/// A Matrix server name: `^[A-Za-z0-9.-]+(?::\d{1,5})?$`.
fn is_matrix_server_name(value: &str) -> bool {
    let (host, port) = match value.split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (value, None),
    };
    !host.is_empty()
        && host
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'-'))
        && port.is_none_or(|port| {
            (1..=5).contains(&port.len()) && port.bytes().all(|byte| byte.is_ascii_digit())
        })
}

/// A Matrix room id: `!<opaque localpart>:<server name>`
/// (`MATRIX_ROOM_ID_PATTERN`).
fn is_matrix_room_id(value: &str) -> bool {
    let Some(rest) = value.strip_prefix('!') else {
        return false;
    };
    let Some((local, server)) = rest.split_once(':') else {
        return false;
    };
    (1..=200).contains(&local.len())
        && local.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'~' | b'=' | b'-')
        })
        && is_matrix_server_name(server)
}

/// JavaScript's `encodeURIComponent`.
fn encode_uri_component(value: &str) -> String {
    let mut encoded = String::with_capacity(value.len());
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric()
            || matches!(
                byte,
                b'-' | b'_' | b'.' | b'!' | b'~' | b'*' | b'\'' | b'(' | b')'
            )
        {
            encoded.push(char::from(byte));
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Slack's own link to a channel, which opens it in the Slack app when it
/// is installed and in the browser otherwise; none unless both ids have
/// the shape of a Slack id (`getSlackChannelUrl`).
pub fn slack_channel_url(team_id: &str, channel_id: &str) -> Option<String> {
    let (team_id, channel_id) = (team_id.trim(), channel_id.trim());
    (is_slack_id(team_id) && is_slack_id(channel_id))
        .then(|| format!("https://slack.com/app_redirect?channel={channel_id}&team={team_id}"))
}

/// Microsoft Teams' link to a channel, what "Get link to channel" copies,
/// on Teams on the web of the cloud the team is in; the tenant left out
/// when it is not known (`getMicrosoftTeamsChannelUrl`).
pub fn teams_channel_url(
    tenant_id: &str,
    team_id: &str,
    channel_id: &str,
    channel_name: &str,
    teams_web_origin: &str,
) -> Option<String> {
    let (tenant_id, team_id, channel_id) = (tenant_id.trim(), team_id.trim(), channel_id.trim());
    let channel_name = match channel_name.trim() {
        "" => "channel",
        name => name,
    };
    if !is_teams_channel_id(channel_id) || !is_microsoft_id(team_id) {
        return None;
    }
    let mut url = format!(
        "{teams_web_origin}/l/channel/{}/{}?groupId={team_id}",
        encode_uri_component(channel_id),
        encode_uri_component(channel_name)
    );
    if is_microsoft_id(tenant_id) {
        url.push_str(&format!("&tenantId={tenant_id}"));
    }
    Some(url)
}

/// A Mattermost server's address (`parseMattermostAddress`): http or
/// https, with no user name, query or fragment.
fn mattermost_address(value: &str) -> Option<Url> {
    let url = Url::parse(value).ok()?;
    let is_web = matches!(url.scheme(), "http" | "https");
    let is_plain = url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none_or(str::is_empty)
        && url.fragment().is_none_or(str::is_empty);
    (is_web && is_plain).then_some(url)
}

/// An address's origin and path, its trailing slashes taken off.
fn origin_and_path(url: &Url) -> String {
    format!(
        "{}{}",
        url.origin().ascii_serialization(),
        url.path().trim_end_matches('/')
    )
}

/// Mattermost's address of a channel, on the server the project was
/// connected to: `<server>/<team>/channels/<channel>`
/// (`getMattermostChannelUrl`).
pub fn mattermost_channel_url(
    server_url: &str,
    team_name: &str,
    channel_name: &str,
) -> Option<String> {
    let server = mattermost_address(server_url.trim())?;
    let (team_name, channel_name) = (team_name.trim(), channel_name.trim());
    if !is_mattermost_name(team_name) || !is_mattermost_name(channel_name) {
        return None;
    }
    Some(format!(
        "{}/{team_name}/channels/{channel_name}",
        origin_and_path(&server)
    ))
}

/// A link to a Matrix room, on the project's Matrix web client when it
/// names one, else a `matrix.to` permalink (`getMatrixChannelUrl`).
pub fn matrix_channel_url(
    room_id: &str,
    homeserver_url: Option<&str>,
    web_client_url: Option<&str>,
) -> Option<String> {
    let room_id = room_id.trim();
    if !is_matrix_room_id(room_id) {
        return None;
    }
    let encoded_room_id = encode_uri_component(room_id);
    let web_client = web_client_url.map_or("", str::trim);
    if !web_client.is_empty() {
        if let Some(client) = mattermost_address(web_client) {
            return Some(format!(
                "{}/#/room/{encoded_room_id}",
                origin_and_path(&client)
            ));
        }
    }
    let mut via_server = room_id
        .split_once(':')
        .map(|(_, server)| server)
        .filter(|server| is_matrix_server_name(server))
        .unwrap_or_default()
        .to_string();
    if via_server.is_empty() {
        if let Some(homeserver) = homeserver_url
            .filter(|url| !url.is_empty())
            .and_then(|url| mattermost_address(url.trim()))
        {
            let host = match (homeserver.host_str(), homeserver.port()) {
                (Some(host), Some(port)) => format!("{host}:{port}"),
                (Some(host), None) => host.to_string(),
                _ => String::new(),
            };
            if is_matrix_server_name(&host) {
                via_server = host;
            }
        }
    }
    Some(if via_server.is_empty() {
        format!("https://matrix.to/#/{encoded_room_id}")
    } else {
        format!(
            "https://matrix.to/#/{encoded_room_id}?via={}",
            encode_uri_component(&via_server)
        )
    })
}

/// The name in addresses of the Mattermost team a channel a record holds
/// is in (`MattermostTeams.getTeamNameOfChannel`): the team the channel
/// was stored with, or - for one that names none - the team the project
/// was connected to; empty when the connection does not list that team.
pub fn mattermost_team_name_of_channel(
    workspace_project_id: &str,
    misc_data: &Value,
    channel_team_id: &str,
) -> String {
    let id_of = |value: &str| -> String {
        if is_mattermost_id(value) {
            value.to_string()
        } else {
            String::new()
        }
    };
    let text_of = |key: &str| stored_text(misc_data.get(key)).to_string();
    let connected_team_id = id_of(workspace_project_id);
    let default_team_id = match id_of(
        misc_data
            .get("teamId")
            .and_then(Value::as_str)
            .unwrap_or_default(),
    ) {
        id if id.is_empty() => connected_team_id.clone(),
        id => id,
    };
    if default_team_id.is_empty() {
        return String::new();
    }
    // The teams as stored, each a Mattermost id, each once.
    let mut teams: Vec<(String, String)> = Vec::new();
    if let Some(listed) = misc_data.get("teams").and_then(Value::as_array) {
        for team in listed {
            let id = id_of(team.get("id").and_then(Value::as_str).unwrap_or_default());
            if id.is_empty() || teams.iter().any(|(kept, _)| *kept == id) {
                continue;
            }
            teams.push((id, stored_text(team.get("name")).to_string()));
        }
    }
    if !teams.iter().any(|(id, _)| *id == default_team_id) {
        teams.push((default_team_id.clone(), text_of("teamName")));
    }
    let connected_team_id = if connected_team_id.is_empty() {
        default_team_id.clone()
    } else {
        connected_team_id
    };
    let team_id = match id_of(channel_team_id) {
        id if id.is_empty() => connected_team_id,
        id => id,
    };
    let team_id = if team_id.is_empty() {
        default_team_id
    } else {
        team_id
    };
    teams
        .into_iter()
        .find(|(id, _)| *id == team_id)
        .map(|(_, name)| name)
        .unwrap_or_default()
}

// ============================================================================
// GET /workspace-notification-rule/number-prefixes
// ============================================================================

/// What a caller who may not read the project's notification rules is told
/// when asking for its number prefixes (`RULE_NUMBER_PREFIXES_PERMISSION_MESSAGE`).
pub const RULE_NUMBER_PREFIXES_PERMISSION_MESSAGE: &str =
    "You do not have permission to read this project's notification rules.";

/// A member of the project who may read its notification rules.
static RULE_NUMBER_PREFIXES_CHECKS: &[Check] = &[
    Check::Member,
    Check::CanRead(
        "WorkspaceNotificationRule",
        RULE_NUMBER_PREFIXES_PERMISSION_MESSAGE,
    ),
];

/// The `Project` column that holds the number prefix of each kind of
/// numbered record a rule can be for (`NUMBER_PREFIX_COLUMN_BY_EVENT_TYPE`).
pub const NUMBER_PREFIX_COLUMN_BY_EVENT_TYPE: [(&str, &str); 5] = [
    ("Incident", "incidentNumberPrefix"),
    ("Alert", "alertNumberPrefix"),
    ("Incident Episode", "incidentEpisodeNumberPrefix"),
    ("Alert Episode", "alertEpisodeNumberPrefix"),
    ("Scheduled Maintenance", "scheduledMaintenanceNumberPrefix"),
];

/// The project's number prefixes by the kind of record a rule is for,
/// `null` for none: `{ numberPrefixes: { "Incident": "INC-", ... } }`. Read
/// as OneUptime: every incident's number and every channel a rule creates
/// carries one, and a Settings Member may edit rules without reading the
/// project's settings.
async fn rule_number_prefixes(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        RULE_NUMBER_PREFIXES_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let project_id = headers
        .props()
        .ok()
        .and_then(|props| props.tenant_id.as_deref())
        .and_then(|tenant| Uuid::parse_str(tenant.trim()).ok());
    let prefixes = match (state.store.pg_pool(), project_id) {
        (Some(pool), Some(project_id)) => read_number_prefixes(pool, project_id).await,
        _ => Ok(None),
    };
    match prefixes {
        Ok(Some(prefixes)) => no_cache_json(json!({ "numberPrefixes": prefixes })),
        Ok(None) => thrown(ExceptionCode::BadDataException, "Project not found"),
        Err(refused) => refused.into_response(),
    }
}

/// The project's number prefixes, as OneUptime reads them; none for a
/// project that is not there.
async fn read_number_prefixes(
    pool: &PgPool,
    project_id: Uuid,
) -> Result<Option<Map<String, Value>>, PlatformError> {
    let columns: Vec<String> = NUMBER_PREFIX_COLUMN_BY_EVENT_TYPE
        .iter()
        .map(|(_, column)| format!(r#""{column}""#))
        .collect();
    // The columns are this file's own.
    let sql = format!(
        r#"SELECT {} FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        columns.join(", ")
    );
    let Some(row) = sqlx::query(sqlx::AssertSqlSafe(sql))
        .bind(project_id)
        .fetch_optional(pool)
        .await
        .map_err(|err| PlatformError::Internal(err.to_string()))?
    else {
        return Ok(None);
    };
    let mut prefixes = Map::new();
    for (event_type, column) in NUMBER_PREFIX_COLUMN_BY_EVENT_TYPE {
        let prefix = row
            .try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .filter(|prefix| !prefix.is_empty());
        prefixes.insert(
            event_type.to_string(),
            prefix.map_or(Value::Null, Value::String),
        );
    }
    Ok(Some(prefixes))
}

// ============================================================================
// GET /workspace-ask-to-connect/:workspaceType
// ============================================================================

/// The roles that may ask everybody: the ones that may uninstall the app
/// (`WORKSPACE_ASK_TO_CONNECT_PERMISSIONS`).
const ASK_TO_CONNECT_PERMISSIONS: &[&str] = &["ProjectOwner", "ProjectAdmin"];

/// `WORKSPACE_ASK_TO_CONNECT_PERMISSION_MESSAGE`.
pub const ASK_TO_CONNECT_PERMISSION_MESSAGE: &str = "Only a Project Owner or Project Admin can ask the project's members to connect their accounts.";

/// What a path naming neither Slack nor Microsoft Teams is refused with.
pub const UNKNOWN_WORKSPACE: &str = "Unknown workspace. Use one of: Slack, MicrosoftTeams.";

/// `UserMiddleware.requireUserAuthentication`, ahead of the handler.
static SIGNED_IN: &[Check] = &[Check::SignedIn];

/// `readCaller`: a member of the project, a Project Owner or Project Admin.
static ASK_TO_CONNECT_CALLER: &[Check] = &[
    Check::Member,
    Check::Permitted(
        Permissions::Listed(ASK_TO_CONNECT_PERMISSIONS),
        ASK_TO_CONNECT_PERMISSION_MESSAGE,
    ),
];

/// The cache namespace of the last run, by project and workspace.
const ASK_RUN_NAMESPACE: &str = "workspace-ask-to-connect-run";

/// The cache namespace of the lock a server asking holds.
const ASK_LOCK_NAMESPACE: &str = "workspace-ask-to-connect-lock";

/// How many of the people a run could not find it names.
const ASK_MAX_NAMED: usize = 50;

/// The states of a run (`WorkspaceAskToConnectState`).
const ASK_STATES: [&str; 3] = ["asking", "done", "stopped"];

/// Node's refusals of a caller of either ask-to-connect route, in Node's
/// order: no one signed in, then a workspace other than Slack or Microsoft
/// Teams, then anyone but a Project Owner or Project Admin of the project.
async fn ask_to_connect_refusal(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    workspace_type: &str,
) -> Option<Response> {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        SIGNED_IN,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return Some(refused);
    }
    if workspace_type != "Slack" && workspace_type != "MicrosoftTeams" {
        return Some(thrown(ExceptionCode::BadDataException, UNKNOWN_WORKSPACE));
    }
    first_refusal(
        ASK_TO_CONNECT_CALLER,
        Envelope::Thrown,
        state,
        headers,
        &no_params,
        &Value::Null,
    )
    .await
}

/// How many members the project has, how many of them connected their
/// account in the workspace, and how the last ask of them all went:
/// `{ memberCount, connectedCount, run }`. For a signed-in Project Owner or
/// Project Admin.
async fn ask_to_connect_status(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(workspace_type): Path<String>,
) -> Response {
    if let Some(refused) = ask_to_connect_refusal(&state, &headers, &workspace_type).await {
        return refused;
    }
    let project_id = headers
        .props()
        .ok()
        .and_then(|props| props.tenant_id.clone())
        .unwrap_or_default();
    match ask_to_connect_status_of(&state, &project_id, &workspace_type).await {
        Ok(status) => no_cache_json(status),
        Err(refused) => refused.into_response(),
    }
}

/// Asks every member of the project who has not connected an account in
/// the workspace, and was not asked lately, to connect one
/// (`WorkspaceAskToConnect.start`): each is looked for by email and sent the
/// bot's direct message with a Connect button, after the answer, on this
/// server. Answers at once with who it set out to ask:
/// `{ memberCount, connectedCount, run }`. For a signed-in Project Owner or
/// Project Admin; refused when the workspace is not connected, or while a run
/// is asking.
async fn ask_to_connect_start(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(workspace_type): Path<String>,
) -> Response {
    if let Some(refused) = ask_to_connect_refusal(&state, &headers, &workspace_type).await {
        return refused;
    }
    let Some(workspace) = AskWorkspace::parse(&workspace_type) else {
        return thrown(ExceptionCode::BadDataException, UNKNOWN_WORKSPACE);
    };
    let caller = headers.props().ok().and_then(|props| {
        let project = props
            .tenant_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok())?;
        let user = props
            .user_id
            .as_deref()
            .and_then(|id| Uuid::parse_str(id.trim()).ok())?;
        Some((project, user))
    });
    let not_connected = || {
        thrown(
            ExceptionCode::BadDataException,
            format!(
                "{} is not connected to this project. Connect it first.",
                workspace.display_name()
            ),
        )
    };
    let (Some((project_id, user_id)), Some(pool)) = (caller, state.store.pg_pool()) else {
        return not_connected();
    };
    let asker = WorkspaceAskToConnect::new(
        pool.clone(),
        Arc::new(dashboard_pg_service(pool, &state)),
        Arc::clone(&state.workspace_cache),
        Arc::clone(&state.workspace_lock_cache),
    )
    .with_dashboard_url(Some(dashboard_address(&state)));
    // The installation's own name, when it goes by one.
    let asker = match &state.workspace_user_groups {
        Some(engine) => asker.with_product_name(engine.product_name().await),
        None => asker,
    };
    // The run goes on after the answer: its handle is let go.
    match asker.start(project_id, workspace, user_id).await {
        Ok((status, _run)) => no_cache_json(status.to_json()),
        Err(AskError::Refused(message)) => thrown(ExceptionCode::BadDataException, message),
        Err(AskError::Failed(reason)) => PlatformError::Internal(reason).into_response(),
    }
}

/// `WorkspaceAskToConnect.getStatus`.
async fn ask_to_connect_status_of(
    state: &PlatformDomainState,
    project_id: &str,
    workspace_type: &str,
) -> Result<Value, PlatformError> {
    let (member_count, connected_count) = match (
        state.store.pg_pool(),
        Uuid::parse_str(project_id.trim()).ok(),
    ) {
        (Some(pool), Some(project)) => {
            let members = member_ids(pool, project).await?;
            let connected = connected_user_ids(pool, project, workspace_type).await?;
            let connected_members = members
                .iter()
                .filter(|member| connected.contains(*member))
                .count();
            (members.len(), connected_members)
        }
        _ => (0, 0),
    };
    let run = read_ask_run(
        state.workspace_cache.as_ref(),
        &ask_run_key(project_id, workspace_type),
    )
    .await;
    Ok(json!({
        "memberCount": member_count,
        "connectedCount": connected_count,
        "run": run,
    }))
}

/// The members of the project - an accepted invitation to one of its
/// teams - by lower-cased id.
async fn member_ids(pool: &PgPool, project_id: Uuid) -> Result<HashSet<String>, PlatformError> {
    let ids: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "TeamMember"
           WHERE "projectId" = $1 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_all(pool)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok(ids
        .into_iter()
        .flatten()
        .map(|id| id.to_string().to_ascii_lowercase())
        .collect())
}

/// The people whose account in the workspace is connected to the project,
/// by lower-cased id.
async fn connected_user_ids(
    pool: &PgPool,
    project_id: Uuid,
    workspace_type: &str,
) -> Result<HashSet<String>, PlatformError> {
    let ids: Vec<Option<Uuid>> = sqlx::query_scalar(
        r#"SELECT "userId" FROM "WorkspaceUserAuthToken"
           WHERE "projectId" = $1 AND "workspaceType" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(workspace_type)
    .fetch_all(pool)
    .await
    .map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok(ids
        .into_iter()
        .flatten()
        .map(|id| id.to_string().to_ascii_lowercase())
        .collect())
}

/// A run's key: the project, lower-cased, and the workspace.
pub fn ask_run_key(project_id: &str, workspace_type: &str) -> String {
    format!(
        "{}:{workspace_type}",
        project_id.trim().to_ascii_lowercase()
    )
}

/// The cache key of `key` in `namespace`, as Node's `GlobalCache` writes it.
pub fn global_cache_key(namespace: &str, key: &str) -> String {
    format!("{namespace}-{key}")
}

/// The last run of `key`, as the page reads it (`readRun`): `stopped` when
/// it says it is asking but no server holds its lock any more; none when
/// there is none, or it cannot be read.
async fn read_ask_run(cache: &dyn CacheBackend, key: &str) -> Value {
    let stored = match cache.get(&global_cache_key(ASK_RUN_NAMESPACE, key)).await {
        Ok(stored) => stored,
        Err(err) => {
            tracing::debug!(error = %err, "Could not read how asking members to connect went.");
            return Value::Null;
        }
    };
    let Some(mut run) = stored
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|value| ask_run_from_json(&value))
    else {
        return Value::Null;
    };
    if run.get("state").and_then(Value::as_str) == Some("asking") {
        let is_held = cache
            .get(&global_cache_key(ASK_LOCK_NAMESPACE, key))
            .await
            .ok()
            .flatten()
            .is_some_and(|holder| !holder.is_empty());
        if !is_held {
            run.insert("state".to_string(), json!("stopped"));
        }
    }
    Value::Object(run)
}

/// A whole number of at least zero; zero for anything else (`readCount`).
fn read_count(value: Option<&Value>) -> u64 {
    match value.and_then(Value::as_f64) {
        Some(count) if count.is_finite() && count > 0.0 => count.floor() as u64,
        _ => 0,
    }
}

/// A run from the cache, as the answer gives it (`runFromJSON`, then
/// `runToJSON`); none when it is not one.
pub fn ask_run_from_json(value: &Value) -> Option<Map<String, Value>> {
    let json = value.as_object()?;
    let state = json.get("state").and_then(Value::as_str)?;
    if !ASK_STATES.contains(&state) {
        return None;
    }
    let started_at = json.get("startedAt").and_then(Value::as_str)?;
    let not_found_names: Vec<Value> = json
        .get("notFoundNames")
        .and_then(Value::as_array)
        .map(|names| {
            names
                .iter()
                .filter_map(Value::as_str)
                .filter(|name| !name.is_empty())
                .take(ASK_MAX_NAMED)
                .map(|name| Value::String(name.to_string()))
                .collect()
        })
        .unwrap_or_default();
    let mut run = Map::new();
    run.insert("state".to_string(), json!(state));
    run.insert("startedAt".to_string(), json!(started_at));
    run.insert(
        "finishedAt".to_string(),
        json.get("finishedAt")
            .and_then(Value::as_str)
            .filter(|finished| !finished.is_empty())
            .map_or(Value::Null, |finished| json!(finished)),
    );
    run.insert(
        "askedByName".to_string(),
        json!(json
            .get("askedByName")
            .and_then(Value::as_str)
            .unwrap_or_default()),
    );
    for count in ["toAskCount", "askedCount", "notFoundCount", "failedCount"] {
        run.insert(count.to_string(), json!(read_count(json.get(count))));
    }
    run.insert("notFoundNames".to_string(), Value::Array(not_found_names));
    Some(run)
}

// ============================================================================
// GET /workspace-channel-members/:recordType/:recordId and POST .../add
// ============================================================================

/// What reading who is in a record's channels is refused with here, for a
/// record that has channels.
pub const CHANNEL_MEMBERS_NOT_SERVED: &str =
    "Reading who is in a record's channels is not served by this OneUptime server yet.";

/// What adding people to a record's channel is refused with here.
pub const CHANNEL_MEMBERS_ADD_NOT_SERVED: &str =
    "Adding people to a record's channels is not served by this OneUptime server yet.";

/// `WORKSPACE_CHANNEL_ADD_MAX_USERS`.
const CHANNEL_ADD_MAX_USERS: usize = 50;

/// `WORKSPACE_CHANNEL_ADD_MAX_TEAMS`.
const CHANNEL_ADD_MAX_TEAMS: usize = 10;

/// `UserMiddleware.requireUserAuthentication`, then
/// `ServerProductRoutes.refuseWhileOffFor(ProductsOfRequest.workspaceChannelRecord)`,
/// then `assertAuthenticatedProjectMember`.
static CHANNEL_MEMBERS_ADD_CHECKS: &[Check] = &[
    Check::SignedIn,
    Check::WorkspaceChannelRecordProductOn,
    Check::Member,
];

/// The record the path names (`readRecord`): a kind of record whose page
/// shows its channels, and an id.
fn read_record_path(record_type: &str, record_id: &str) -> Result<ChannelRecordType, Response> {
    let Some(record_type) = ChannelRecordType::parse(record_type) else {
        return Err(thrown(
            ExceptionCode::BadDataException,
            unknown_record_type(),
        ));
    };
    if !is_object_id(record_id) {
        return Err(thrown(
            ExceptionCode::BadDataException,
            "The record id is not a valid id.",
        ));
    }
    Ok(record_type)
}

/// The channels of a record that people are in (`readChannels`): each an
/// object naming an id and Slack, Microsoft Teams, Mattermost or Matrix,
/// each once.
fn member_channels(channels: &[Value]) -> Vec<&Map<String, Value>> {
    let mut seen: HashSet<String> = HashSet::new();
    channels
        .iter()
        .filter_map(Value::as_object)
        .filter(|channel| {
            let id = channel
                .get("id")
                .and_then(Value::as_str)
                .unwrap_or_default();
            let workspace_type = channel
                .get("workspaceType")
                .and_then(Value::as_str)
                .unwrap_or_default();
            !id.is_empty()
                && LINKED_WORKSPACES.contains(&workspace_type)
                && seen.insert(format!("{workspace_type}:{id}"))
        })
        .collect()
}

/// Who is in a record's channels: `{ canAddPeople, channels }`. A record
/// with no channel of its own has nobody to show, and is answered as Node
/// answers it; reading who is in a channel - Slack's, Microsoft Teams',
/// Mattermost's or Matrix's - is not served here yet.
async fn channel_members(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        CHANNEL_LINK_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let record_type = match read_record_path(&record_type, &record_id) {
        Ok(record_type) => record_type,
        Err(refused) => return refused,
    };
    let record = match read_record_as_caller(&state, &headers, record_type, &record_id).await {
        Ok(record) => record,
        Err(refused) => return refused.into_response(),
    };
    match read_record_channels(record.pool, record.record_type, record.id).await {
        Ok(channels) if member_channels(&channels).is_empty() => {
            no_cache_json(json!({ "canAddPeople": false, "channels": [] }))
        }
        Ok(_) => thrown(ExceptionCode::BadDataException, CHANNEL_MEMBERS_NOT_SERVED),
        Err(refused) => refused.into_response(),
    }
}

/// A list of ids in the body (`readIds`): none when it names none; refused
/// when it is not a list of ids, or names more than `max`.
fn read_ids(body: &Map<String, Value>, key: &str, max: usize) -> Result<usize, Response> {
    let not_ids = || {
        thrown(
            ExceptionCode::BadDataException,
            format!("{key} must be a list of ids."),
        )
    };
    let ids = match body.get(key) {
        None | Some(Value::Null) => return Ok(0),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(not_ids()),
    };
    if ids.len() > max {
        return Err(thrown(
            ExceptionCode::BadDataException,
            format!("{key} may name at most {max} at a time."),
        ));
    }
    if !ids.iter().all(|id| id.as_str().is_some_and(is_object_id)) {
        return Err(not_ids());
    }
    Ok(ids.len())
}

/// Adds people to one of a record's channels. Asks what Node asks - a
/// signed-in member, while the record's product is on, naming a record,
/// a channel and people, and a record they can read - then refuses:
/// adding people to a channel is not served here yet.
async fn channel_members_add(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path((record_type, record_id)): Path<(String, String)>,
    body: Bytes,
) -> Response {
    let params = HashMap::from([("recordType".to_string(), record_type.clone())]);
    if let Some(refused) = first_refusal(
        CHANNEL_MEMBERS_ADD_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let record_type = match read_record_path(&record_type, &record_id) {
        Ok(record_type) => record_type,
        Err(refused) => return refused,
    };
    let body = match serde_json::from_slice::<Value>(&body) {
        Ok(Value::Object(body)) => body,
        _ => Map::new(),
    };
    if stored_text(body.get("channelId")).is_empty() {
        return thrown(ExceptionCode::BadDataException, "channelId is required.");
    }
    let named = read_ids(&body, "userIds", CHANNEL_ADD_MAX_USERS).and_then(|users| {
        read_ids(&body, "teamIds", CHANNEL_ADD_MAX_TEAMS).map(|teams| users + teams)
    });
    match named {
        Ok(0) => {
            return thrown(
                ExceptionCode::BadDataException,
                "Name at least one person or team to add.",
            )
        }
        Ok(_) => {}
        Err(refused) => return refused,
    }
    if let Err(refused) = read_record_as_caller(&state, &headers, record_type, &record_id).await {
        return refused.into_response();
    }
    thrown(
        ExceptionCode::BadDataException,
        CHANNEL_MEMBERS_ADD_NOT_SERVED,
    )
}

// ============================================================================
// POST /workspace-notification-summary/test/:id
// ============================================================================

/// `TestSendAccess.assertMaySendTest` of a summary, before the summary is
/// read: a member, on a credential that may make changes, on the plan
/// summaries are sold on, who could create one.
static SUMMARY_TEST_CHECKS: &[Check] = &[
    Check::Member,
    Check::CanWrite,
    Check::OnPlan(PlanType::Growth),
    Check::CanCreate("WorkspaceNotificationSummary", TEST_NOTIFICATION_REFUSED),
];

/// `CommonAPI.assertResourceBelongsToProject`'s refusal: the record is of
/// another project, or there is none.
const NOT_OF_PROJECT: &str = "You are not authorized to access this project's data.";

/// Who sends a test, and the record tested, read with the caller's own
/// permissions in the one project they are a member of
/// (`TestSendAccess.assertMaySendTest`'s last step): one of another project
/// and one that does not exist are answered alike.
struct TestSend<'a> {
    pool: &'a PgPool,
    record_id: Uuid,
    /// The person sending the test, for its Notification Logs.
    user_id: Option<Uuid>,
}

async fn read_tested_record<'a>(
    state: &'a PlatformDomainState,
    headers: &RequestHeaders,
    table_name: &'static str,
    record_id: &str,
) -> Result<TestSend<'a>, Response> {
    let not_of_project = || thrown(ExceptionCode::NotAuthorizedException, NOT_OF_PROJECT);
    let props = headers
        .props()
        .map_err(IntoResponse::into_response)?
        .clone();
    let id_of = |id: Option<&str>| id.and_then(|id| Uuid::parse_str(id.trim()).ok());
    let (Some(pool), Some(table), Some(project_id), true) = (
        state.store.pg_pool(),
        find_table(table_name),
        id_of(props.tenant_id.as_deref()),
        is_object_id(record_id),
    ) else {
        return Err(not_of_project());
    };
    let Some(record_id) = id_of(Some(record_id)) else {
        return Err(not_of_project());
    };
    let select = Map::from_iter([("projectId".to_string(), Value::Bool(true))]);
    let record = dashboard_pg_service(pool, state)
        .find_one_by_id(table, record_id, Some(&select), &props)
        .await
        .map_err(|err| thrown(err.exception_code(), err.to_string()))?;
    let of_project = record
        .as_ref()
        .and_then(|row| row.get("projectId"))
        .and_then(ou_db_pg::relation_id::read);
    if id_of(of_project.as_deref()) != Some(project_id) {
        return Err(not_of_project());
    }
    Ok(TestSend {
        pool,
        record_id,
        user_id: id_of(props.user_id.as_deref()),
    })
}

/// What posts as projects' bots: the server's, else one of the store's database.
fn bot_posts(state: &PlatformDomainState, pool: &PgPool) -> WorkspaceBotPosts {
    state.workspace_bot_posts.clone().unwrap_or_else(|| {
        WorkspaceBotPosts::new(pool.clone(), Arc::new(dashboard_pg_service(pool, state)))
    })
}

/// The Dashboard's address, `<protocol>://<host>/dashboard`.
fn dashboard_address(state: &PlatformDomainState) -> String {
    format!(
        "{}://{}/dashboard",
        state.config.http_protocol.trim_end_matches("://"),
        state.config.host.trim().trim_end_matches('/')
    )
}

/// "Send Test Now" of a summary (`testSummary`): posts it in its channels at
/// once, and answers nothing more. A test a channel did not get is a 400
/// whose message says so in English, and whose `channels` say what became of
/// it in each channel - posted, or not with why - for the Dashboard to list
/// in the reader's language.
async fn summary_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(summary_id): Path<String>,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        SUMMARY_TEST_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let tested = match read_tested_record(
        &state,
        &headers,
        "WorkspaceNotificationSummary",
        &summary_id,
    )
    .await
    {
        Ok(tested) => tested,
        Err(refused) => return refused,
    };
    let service = state
        .hooked_service
        .clone()
        .unwrap_or_else(|| Arc::new(dashboard_pg_service(tested.pool, &state)));
    let sender = SummarySender::new(
        tested.pool.clone(),
        service,
        bot_posts(&state, tested.pool),
        dashboard_address(&state),
    );
    match sender
        .send_summary(tested.record_id, tested.user_id, true, chrono::Utc::now())
        .await
    {
        Ok(_) => no_cache_json(json!({})),
        Err(SummarySendError::TestNotPosted { message, channels }) => (
            StatusCode::BAD_REQUEST,
            axum::Json(json!({ "message": message, "channels": channels })),
        )
            .into_response(),
        Err(err @ (SummarySendError::NotFound | SummarySendError::NotSendable(_))) => {
            thrown(ExceptionCode::BadDataException, err.to_string())
        }
        Err(SummarySendError::Failed(reason)) => PlatformError::Internal(reason).into_response(),
    }
}

// ============================================================================
// POST /workspace-notification-rule/test/:id
// ============================================================================

/// `TestSendAccess`'s `TEST_NOTIFICATION_PERMISSION_MESSAGE`.
const TEST_NOTIFICATION_REFUSED: &str =
    "You do not have permission to send test notifications in this project.";

/// `TestSendAccess.assertMaySendTest` of a rule, before the rule is read: a
/// member, on a credential that may make changes, on the plan rules are sold
/// on, who could create one - whoever could make OneUptime post into these
/// channels anyway.
static RULE_TEST_CHECKS: &[Check] = &[
    Check::Member,
    Check::CanWrite,
    Check::OnPlan(PlanType::Growth),
    Check::CanCreate("WorkspaceNotificationRule", TEST_NOTIFICATION_REFUSED),
];

/// "Test Rule" (`testRule`): posts a test message where the rule posts, and
/// for a rule that opens a channel for each record opens one, invites the
/// person testing and posts there. Answers nothing more; what the rule, a
/// connection or a workspace refused is a 400 in Node's words.
async fn rule_test(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(rule_id): Path<String>,
) -> Response {
    let no_params = HashMap::new();
    if let Some(refused) = first_refusal(
        RULE_TEST_CHECKS,
        Envelope::Thrown,
        &state,
        &headers,
        &no_params,
        &Value::Null,
    )
    .await
    {
        return refused;
    }
    let tested =
        match read_tested_record(&state, &headers, "WorkspaceNotificationRule", &rule_id).await {
            Ok(tested) => tested,
            Err(refused) => return refused,
        };
    // A member signed in: an API key reaches no rule test (`Check::Member`).
    let Some(tester) = tested.user_id else {
        return thrown(ExceptionCode::NotAuthorizedException, NOT_OF_PROJECT);
    };
    let posts = bot_posts(&state, tested.pool);
    match test_rule(&posts, tested.pool, tested.record_id, tester).await {
        Ok(()) => no_cache_json(json!({})),
        Err(RuleTestError::Refused(message)) => thrown(ExceptionCode::BadDataException, message),
        Err(RuleTestError::Unavailable(reason)) => PlatformError::Internal(reason).into_response(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn record_kinds_are_read_as_node_names_them() {
        for kind in ChannelRecordType::ALL {
            assert_eq!(ChannelRecordType::parse(kind.as_str()), Some(kind));
        }
        assert_eq!(ChannelRecordType::parse("Incident"), None);
        assert_eq!(ChannelRecordType::parse(""), None);
        assert_eq!(
            unknown_record_type(),
            "Unknown record type. Use one of: incident, alert, incident-episode, alert-episode, scheduled-maintenance."
        );
        assert_eq!(
            ChannelRecordType::ScheduledMaintenance.product(),
            ProductKey::ScheduledMaintenance
        );
        assert_eq!(
            ChannelRecordType::AlertEpisode.product(),
            ProductKey::Alerts
        );
        assert_eq!(
            ChannelRecordType::IncidentEpisode.product(),
            ProductKey::Incidents
        );
    }

    #[test]
    fn an_object_id_is_a_hyphenated_uuid() {
        assert!(is_object_id("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11"));
        assert!(is_object_id("5A0DD5F6-1B4B-4E4E-9B8E-6F0E0F7A1C11"));
        assert!(!is_object_id("5a0dd5f61b4b4e4e9b8e6f0e0f7a1c11"));
        assert!(!is_object_id(" 5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11"));
        assert!(!is_object_id("5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c1g"));
    }

    #[test]
    fn slack_links_are_built_only_from_slack_ids() {
        assert_eq!(
            slack_channel_url(" T0123ABC ", "C0456DEF").as_deref(),
            Some("https://slack.com/app_redirect?channel=C0456DEF&team=T0123ABC")
        );
        assert_eq!(slack_channel_url("T0123ABC", "c0456def"), None);
        assert_eq!(slack_channel_url("T0123ABC", "C0456DEF&team=evil"), None);
        assert_eq!(slack_channel_url("", "C0456DEF"), None);
    }

    #[test]
    fn teams_links_carry_the_team_and_a_known_tenant() {
        let team = "11111111-2222-3333-4444-555555555555";
        let tenant = "66666666-7777-8888-9999-000000000000";
        assert_eq!(
            teams_channel_url(
                tenant,
                team,
                "19:abc_DEF-1.2@thread.tacv2",
                "inc 42",
                "https://teams.microsoft.com"
            )
            .as_deref(),
            Some("https://teams.microsoft.com/l/channel/19%3Aabc_DEF-1.2%40thread.tacv2/inc%2042?groupId=11111111-2222-3333-4444-555555555555&tenantId=66666666-7777-8888-9999-000000000000")
        );
        assert_eq!(
            teams_channel_url("", team, "19:x@thread.skype", "", "https://gov.teams.microsoft.us")
                .as_deref(),
            Some("https://gov.teams.microsoft.us/l/channel/19%3Ax%40thread.skype/channel?groupId=11111111-2222-3333-4444-555555555555")
        );
        assert_eq!(
            teams_channel_url(tenant, "not-a-guid", "19:x@thread.tacv2", "a", "https://t"),
            None
        );
        assert_eq!(
            teams_channel_url(tenant, team, "19:x/y@thread.tacv2", "a", "https://t"),
            None
        );
    }

    #[test]
    fn mattermost_links_are_on_the_connected_server_only() {
        assert_eq!(
            mattermost_channel_url("https://chat.example.com/mm/", "ops", "inc-42").as_deref(),
            Some("https://chat.example.com/mm/ops/channels/inc-42")
        );
        assert_eq!(
            mattermost_channel_url("http://chat.example.com:8065", "ops", "inc-42").as_deref(),
            Some("http://chat.example.com:8065/ops/channels/inc-42")
        );
        assert_eq!(
            mattermost_channel_url("https://user@chat.example.com", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("https://chat.example.com/?a=b", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("chat.example.com", "ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("https://chat.example.com", "Ops", "inc-42"),
            None
        );
        assert_eq!(
            mattermost_channel_url("ftp://chat.example.com", "ops", "inc-42"),
            None
        );
    }

    #[test]
    fn matrix_links_open_the_web_client_or_matrix_to() {
        assert_eq!(
            matrix_channel_url("!abc:example.org", None, Some("https://app.element.io/"))
                .as_deref(),
            Some("https://app.element.io/#/room/!abc%3Aexample.org")
        );
        assert_eq!(
            matrix_channel_url(
                "!abc:example.org:8448",
                Some("https://hs.example.org"),
                None
            )
            .as_deref(),
            Some("https://matrix.to/#/!abc%3Aexample.org%3A8448?via=example.org%3A8448")
        );
        assert_eq!(
            matrix_channel_url("!abc:example.org", None, Some("not an address")).as_deref(),
            Some("https://matrix.to/#/!abc%3Aexample.org?via=example.org")
        );
        assert_eq!(matrix_channel_url("#alias:example.org", None, None), None);
        assert_eq!(matrix_channel_url("!a b:example.org", None, None), None);
    }

    #[test]
    fn a_mattermost_channel_is_in_the_team_it_names_or_the_connected_one() {
        let connected = "aaaaaaaaaaaaaaaaaaaaaaaaaa";
        let other = "bbbbbbbbbbbbbbbbbbbbbbbbbb";
        let misc = json!({
            "teamId": connected,
            "teamName": "ops",
            "teams": [
                { "id": other, "name": "platform" },
                { "id": "not-an-id", "name": "ignored" }
            ]
        });
        assert_eq!(mattermost_team_name_of_channel(connected, &misc, ""), "ops");
        assert_eq!(
            mattermost_team_name_of_channel(connected, &misc, other),
            "platform"
        );
        assert_eq!(
            mattermost_team_name_of_channel(connected, &misc, "cccccccccccccccccccccccccc"),
            ""
        );
        assert_eq!(mattermost_team_name_of_channel("", &json!({}), ""), "");
        // A connection listing the default team takes its name as listed.
        let renamed = json!({ "teamId": connected, "teamName": "old", "teams": [{ "id": connected, "name": "new" }] });
        assert_eq!(
            mattermost_team_name_of_channel(connected, &renamed, ""),
            "new"
        );
    }

    #[test]
    fn a_run_is_read_as_the_page_reads_it() {
        assert_eq!(ask_run_from_json(&json!({ "state": "asking" })), None);
        assert_eq!(
            ask_run_from_json(&json!({ "state": "paused", "startedAt": "x" })),
            None
        );
        let names: Vec<String> = (0..60).map(|n| format!("p{n}")).collect();
        let run = ask_run_from_json(&json!({
            "state": "done",
            "startedAt": "2026-12-16T10:00:00.000Z",
            "askedByName": "Ada",
            "toAskCount": 3.7,
            "askedCount": -1,
            "notFoundCount": "2",
            "notFoundNames": names,
        }));
        assert!(run.is_some());
        let run = Value::Object(run.unwrap_or_default());
        assert_eq!(run["state"], json!("done"));
        assert_eq!(run["askedByName"], json!("Ada"));
        assert_eq!(run["finishedAt"], Value::Null);
        assert_eq!(run["toAskCount"], json!(3));
        assert_eq!(run["askedCount"], json!(0));
        assert_eq!(run["notFoundCount"], json!(0));
        assert_eq!(run["failedCount"], json!(0));
        assert_eq!(run["notFoundNames"].as_array().map(Vec::len), Some(50));
        assert_eq!(
            ask_run_key(" 5A0DD5F6-1B4B-4E4E-9B8E-6F0E0F7A1C11 ", "Slack"),
            "5a0dd5f6-1b4b-4e4e-9b8e-6f0e0f7a1c11:Slack"
        );
        assert_eq!(
            global_cache_key(ASK_RUN_NAMESPACE, "p:Slack"),
            "workspace-ask-to-connect-run-p:Slack"
        );
    }

    #[test]
    fn uri_components_are_encoded_as_javascript_encodes_them() {
        assert_eq!(
            encode_uri_component("a-b_c.d!e~f*g'h(i)j"),
            "a-b_c.d!e~f*g'h(i)j"
        );
        assert_eq!(encode_uri_component("a b/c:d@é"), "a%20b%2Fc%3Ad%40%C3%A9");
    }
}
