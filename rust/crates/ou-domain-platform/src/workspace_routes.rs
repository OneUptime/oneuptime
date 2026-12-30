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
//! - `GET /workspace-channel-members/:recordType/:recordId`: who is in a
//!   record's own channels, and whether the caller may add people;
//! - `POST /workspace-channel-members/:recordType/:recordId/add`: adds
//!   people to one of them ([`ou_notifications::workspace_channel_members`]).

use crate::caller_guard::{first_refusal, Check, Envelope, Permissions};
use crate::custom_domain_readiness::no_cache_json;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::state::PlatformDomainState;
use crate::{PlatformError, RequestHeaders};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use ou_cache::CacheBackend;
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::workspace_messaging::WorkspaceEventType;
use ou_db_pg::{find_table, PlanType};
use ou_model_hooks::DashboardUrl;
use ou_notifications::workspace_ask_to_connect::{AskError, AskWorkspace, WorkspaceAskToConnect};
use ou_notifications::workspace_bot_posts::WorkspaceBotPosts;
use ou_notifications::workspace_channel_links::{
    is_object_id, matrix_channel_url, mattermost_channel_url, mattermost_team_name_of_channel,
    slack_channel_url, stored_text, teams_channel_url, teams_web_origin,
};
use ou_notifications::workspace_channel_members::{
    channels_to_json, noun_of, read_channels, AddError, ChannelMembers, ChannelRecord,
};
use ou_notifications::{test_rule, RuleTestError};
use ou_wire::ExceptionCode;
use ou_workers::workspace_summary::{SummarySendError, SummarySender};
use serde::Serialize;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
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

    /// The kind, as a rule's events and the Notification Logs name it.
    pub const fn event_type(self) -> WorkspaceEventType {
        match self {
            Self::Incident => WorkspaceEventType::Incident,
            Self::Alert => WorkspaceEventType::Alert,
            Self::IncidentEpisode => WorkspaceEventType::IncidentEpisode,
            Self::AlertEpisode => WorkspaceEventType::AlertEpisode,
            Self::ScheduledMaintenance => WorkspaceEventType::ScheduledMaintenance,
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
        .map_err(PlatformError::thrown)?;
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
           WHERE "projectId" = $1 AND "workspaceType" = $2
             AND "createdByUserId" IS NULL AND "deletedAt" IS NULL"#,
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

/// What reads and adds to records' channels, through the projects' bots.
fn channel_members_of(state: &PlatformDomainState, pool: &PgPool) -> ChannelMembers {
    let protocol = state.config.http_protocol.trim_end_matches("://");
    ChannelMembers::new(
        bot_posts(state, pool),
        pool.clone(),
        Arc::clone(&state.workspace_cache),
        DashboardUrl::new(protocol == "https", state.config.host.trim()),
    )
}

/// The record a page asks about, as the channels' reader names it.
fn channel_record(record: &ReadableRecord<'_>) -> ChannelRecord {
    ChannelRecord {
        kind: record.record_type.event_type(),
        id: record.id,
        project_id: record.project_id,
    }
}

/// Whether an update of the record by the caller would write it
/// (`DatabaseService.findOneUpdatableById`: the table's update permission,
/// the labels and owners their grants reach). `Ok(false)` when it would not,
/// and for a refusal of the caller - one without permission, or on a plan
/// that does not have it; any other failure is the error.
async fn may_edit_record(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    record: &ReadableRecord<'_>,
) -> Result<bool, PlatformError> {
    let props = headers.props()?;
    let Some(table) = find_table(record.record_type.table()) else {
        return Ok(false);
    };
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    match dashboard_pg_service(record.pool, state)
        .find_one_updatable_by_id(table, record.id, &select, props)
        .await
    {
        Ok(row) => Ok(row.is_some()),
        Err(err)
            if matches!(
                err.exception_code(),
                ExceptionCode::NotAuthorizedException | ExceptionCode::PaymentRequiredException
            ) =>
        {
            Ok(false)
        }
        Err(err) => Err(PlatformError::thrown(err)),
    }
}

/// Who is in a record's channels: `{ canAddPeople, channels }` - each of
/// the record's Slack, Microsoft Teams, Mattermost and Matrix channels, the
/// people in it and whether the caller is one of them. For whoever can read
/// the record: it is read with their own permissions first, so a private
/// incident's channel is no easier to find than the incident; its channels
/// are then read as OneUptime. The caller may add people when they may edit
/// the record.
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
    let channels = match read_record_channels(record.pool, record.record_type, record.id).await {
        Ok(stored) => read_channels(&Value::Array(stored)),
        Err(refused) => return refused.into_response(),
    };
    if channels.is_empty() {
        return no_cache_json(channels_to_json(&[], false));
    }
    let viewer = headers
        .props()
        .ok()
        .and_then(|props| props.user_id.as_deref())
        .and_then(|id| Uuid::parse_str(id.trim()).ok());
    // A person who may edit the record; a refusal is a no, not an error.
    let can_add_people = viewer.is_some()
        && may_edit_record(&state, &headers, &record)
            .await
            .unwrap_or_else(|err| {
                tracing::error!(error = %err, "Could not tell whether the caller may add people to a record's channels.");
                false
            });
    match channel_members_of(&state, record.pool)
        .read(&channel_record(&record), &channels, viewer)
        .await
    {
        Ok(read) => no_cache_json(channels_to_json(&read, can_add_people)),
        Err(reason) => PlatformError::Internal(reason).into_response(),
    }
}

/// A list of ids in the body (`readIds`): none when it names none; refused
/// when it is not a list of ids, or names more than `max`.
fn read_ids(body: &Map<String, Value>, key: &str, max: usize) -> Result<Vec<Uuid>, Response> {
    let not_ids = || {
        thrown(
            ExceptionCode::BadDataException,
            format!("{key} must be a list of ids."),
        )
    };
    let ids = match body.get(key) {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(not_ids()),
    };
    if ids.len() > max {
        return Err(thrown(
            ExceptionCode::BadDataException,
            format!("{key} may name at most {max} at a time."),
        ));
    }
    ids.iter()
        .map(|id| {
            id.as_str()
                .filter(|id| is_object_id(id))
                .and_then(|id| Uuid::parse_str(id).ok())
                .ok_or_else(not_ids)
        })
        .collect()
}

/// Adds people to one of a record's own Slack, Mattermost or Matrix
/// channels: `{ channelId, userIds?, teamIds? }`, each user and everybody in
/// each team, members of the project only, answered for each:
/// `{ channelState?, results: [{ userId, name, outcome }] }`. For a
/// signed-in member of the project who may edit the record, while its
/// product is on; only into a channel the record holds.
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
    let channel_id = stored_text(body.get("channelId")).to_string();
    if channel_id.is_empty() {
        return thrown(ExceptionCode::BadDataException, "channelId is required.");
    }
    let named = read_ids(&body, "userIds", CHANNEL_ADD_MAX_USERS).and_then(|users| {
        read_ids(&body, "teamIds", CHANNEL_ADD_MAX_TEAMS).map(|teams| (users, teams))
    });
    let (user_ids, team_ids) = match named {
        Ok((users, teams)) if users.is_empty() && teams.is_empty() => {
            return thrown(
                ExceptionCode::BadDataException,
                "Name at least one person or team to add.",
            )
        }
        Ok(named) => named,
        Err(refused) => return refused,
    };
    let record = match read_record_as_caller(&state, &headers, record_type, &record_id).await {
        Ok(record) => record,
        Err(refused) => return refused.into_response(),
    };
    let noun = noun_of(record_type.event_type());
    let cannot_add = || {
        thrown(
            ExceptionCode::NotAuthorizedException,
            format!("You do not have permission to add people to this {noun}'s channel: it needs permission to edit the {noun}."),
        )
    };
    // A person adds people: the feed says who.
    let Some(actor) = headers
        .props()
        .ok()
        .and_then(|props| props.user_id.as_deref())
        .and_then(|id| Uuid::parse_str(id.trim()).ok())
    else {
        return cannot_add();
    };
    match may_edit_record(&state, &headers, &record).await {
        Ok(true) => {}
        Ok(false) => return cannot_add(),
        Err(err) => return err.into_response(),
    }
    let channels = match read_record_channels(record.pool, record.record_type, record.id).await {
        Ok(stored) => read_channels(&Value::Array(stored)),
        Err(refused) => return refused.into_response(),
    };
    match channel_members_of(&state, record.pool)
        .add(
            &channel_record(&record),
            &channels,
            &channel_id,
            actor,
            &user_ids,
            &team_ids,
        )
        .await
    {
        Ok(answer) => no_cache_json(answer.to_json()),
        Err(AddError::NotFound(message)) => thrown(ExceptionCode::NotFoundException, message),
        Err(AddError::Refused(message)) => thrown(ExceptionCode::BadDataException, message),
        Err(AddError::Unavailable(reason)) => PlatformError::Internal(reason).into_response(),
    }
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
        .map_err(|error| PlatformError::thrown(error).into_response())?;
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
pub(crate) fn bot_posts(state: &PlatformDomainState, pool: &PgPool) -> WorkspaceBotPosts {
    state.workspace_bot_posts.clone().unwrap_or_else(|| {
        WorkspaceBotPosts::new(pool.clone(), Arc::new(dashboard_pg_service(pool, state)))
            .with_teams_client(state.teams_connect.client())
            .with_teams_app(state.teams_connect.credentials.clone())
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
        Err(RuleTestError::Unavailable(message)) => PlatformError::failed(message).into_response(),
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

    #[tokio::test]
    async fn connected_user_ids_ignores_links_with_a_creator(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project = Uuid::new_v4();
        let typed_user = Uuid::new_v4();
        let signed_user = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Routes', $2, NOW(), NOW(), 1)"#,
        )
        .bind(project)
        .bind(format!("wr-{}", project.simple()))
        .execute(&pool)
        .await?;
        for (uid, tag) in [(typed_user, "typed"), (signed_user, "signed")] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "createdAt", "updatedAt", "version")
                   VALUES ($1, $2, $3, $4, NOW(), NOW(), 1)"#,
            )
            .bind(uid)
            .bind(format!("{tag}@example.com"))
            .bind(tag)
            .bind(format!("{tag}-{}", uid.simple()))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "WorkspaceUserAuthToken" (
                   "_id", "projectId", "userId", "workspaceType", "workspaceUserId", "authToken",
                   "miscData", "createdByUserId", "createdAt", "updatedAt", "version"
               ) VALUES
                   ($1, $2, $3, 'Slack', 'U_TYPED', '', '{}'::jsonb, $3, NOW(), NOW(), 1),
                   ($4, $2, $5, 'Slack', 'U_SIGNED', '', '{}'::jsonb, NULL, NOW(), NOW(), 1)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(typed_user)
        .bind(Uuid::new_v4())
        .bind(signed_user)
        .execute(&pool)
        .await?;

        let connected = connected_user_ids(&pool, project, "Slack")
            .await
            .map_err(|err| format!("{err:?}"))?;
        assert!(!connected.contains(&typed_user.to_string().to_ascii_lowercase()));
        assert!(connected.contains(&signed_user.to_string().to_ascii_lowercase()));
        Ok(())
    }
}
