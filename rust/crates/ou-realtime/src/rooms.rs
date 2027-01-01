//! Exact OneUptime Socket.IO room naming, parsing, and wire event message schemas.
//!
//! Parity with `packages/Common/Utils/Realtime.ts`,
//! `packages/Common/Types/Realtime/EventName.ts`,
//! `packages/Common/Types/Realtime/ListenToModelEventJSON.ts`,
//! `packages/Common/Types/Realtime/ListenToModelEventOutcome.ts`, and
//! `packages/Common/Types/Realtime/PostmortemDocumentMessages.ts`.

use base64::alphabet;
use base64::engine::general_purpose::{GeneralPurpose, GeneralPurposeConfig};
use base64::Engine as _;
use serde::{Deserialize, Serialize};
use uuid::Uuid;

/// Whether `id` is an id as `ObjectID.isValidUUID` takes one: the hyphenated form, in any case.
pub(crate) fn is_object_id(id: &str) -> bool {
    id.len() == 36 && Uuid::try_parse(id).is_ok()
}

/// Base64 as a page sends it and Node reads it (`isBase64`): the standard alphabet, padded; the
/// unused bits of the last character are not asked to be zero.
const PAGE_BASE64: GeneralPurpose = GeneralPurpose::new(
    &alphabet::STANDARD,
    GeneralPurposeConfig::new().with_decode_allow_trailing_bits(true),
);

/// Exact suffix for project usage rooms (`{tenantId}-ProjectUsage`).
pub const PROJECT_USAGE_ROOM_SUFFIX: &str = "ProjectUsage";

/// Exact middle segment for postmortem collaboration rooms.
pub const POSTMORTEM_DOCUMENT_ROOM_TABLE: &str = "IncidentPostmortemDocument";

/// The longest name of a model in a request to listen, in bytes. The longest there is has 50.
pub const MAX_MODEL_NAME_BYTES: usize = 128;

/// Maximum decoded Yjs state vector bytes on `JoinPostmortemDocument` (`64 KiB`).
pub const MAX_POSTMORTEM_STATE_VECTOR_BYTES: usize = 64 * 1024;

/// Maximum decoded Yjs document update bytes (`4 MiB`).
pub const MAX_POSTMORTEM_UPDATE_BYTES: usize = 4 * 1024 * 1024;

/// Maximum decoded Yjs awareness update bytes (`64 KiB`).
pub const MAX_POSTMORTEM_AWARENESS_BYTES: usize = 64 * 1024;

/// Exact client->server event names (`EventName.ts`).
pub mod client_events {
    /// Subscribe to a model or single-record room.
    pub const LISTEN_TO_MODEL_EVENT: &str = "ListenToModelEvent";
    /// Unsubscribe from a model or single-record room.
    pub const STOP_LISTEN_TO_MODEL_EVENT: &str = "StopListenToModelEvent";
    /// Subscribe to a project's product usage updates.
    pub const LISTEN_TO_PROJECT_USAGE: &str = "ListenToProjectUsage";
    /// Unsubscribe from a project's product usage updates.
    pub const STOP_LISTEN_TO_PROJECT_USAGE: &str = "StopListenToProjectUsage";
    /// Open collaborative editing on an incident postmortem document.
    pub const JOIN_POSTMORTEM_DOCUMENT: &str = "JoinPostmortemDocument";
    /// Persist and broadcast a Yjs document edit.
    pub const POSTMORTEM_DOCUMENT_UPDATE: &str = "PostmortemDocumentUpdate";
    /// Broadcast ephemeral Yjs cursor/presence awareness.
    pub const POSTMORTEM_DOCUMENT_AWARENESS: &str = "PostmortemDocumentAwareness";
    /// Leave a postmortem collaboration room.
    pub const LEAVE_POSTMORTEM_DOCUMENT: &str = "LeavePostmortemDocument";
}

/// Exact server->client control event names (`EventName.ts`).
pub mod server_events {
    /// Issued 60 seconds before the socket's access token expires (payload `{}`).
    pub const SESSION_EXPIRING: &str = "SessionExpiring";
    /// Session missing, invalid, expired, or ended (payload `{}` or refused join request).
    pub const AUTHENTICATION_REQUIRED: &str = "AuthenticationRequired";
    /// Project requires SSO not present on socket handshake.
    pub const SSO_AUTHORIZATION_REQUIRED: &str = "SsoAuthorizationRequired";
    /// Socket was removed from all rooms of a project (payload `{ tenantId }`).
    pub const PROJECT_ROOMS_LEFT: &str = "ProjectRoomsLeft";
}

/// Model CRUD event kind (`ModelEventType.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ModelEventType {
    /// Record created.
    Create,
    /// Record updated.
    Update,
    /// Record deleted.
    Delete,
}

impl ModelEventType {
    /// Canonical PascalCase wire string.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Create => "Create",
            Self::Update => "Update",
            Self::Delete => "Delete",
        }
    }

    /// Parses `"Create"`, `"Update"`, or `"Delete"`.
    pub fn parse(raw: &str) -> Option<Self> {
        match raw {
            "Create" => Some(Self::Create),
            "Update" => Some(Self::Update),
            "Delete" => Some(Self::Delete),
            _ => None,
        }
    }
}

/// Backing database kind carried in `ListenToModelEvent` (`DatabaseType.ts`), on the wire as
/// the dashboard sends it: `"Database"` or `"AnalyticsDatabase"`. The variant names are read
/// too, as earlier Rust clients sent them.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DatabaseType {
    /// PostgreSQL relational model (`"Database"`).
    #[serde(rename = "Database", alias = "Postgres")]
    Postgres,
    /// ClickHouse analytics model (`"AnalyticsDatabase"`).
    #[serde(rename = "AnalyticsDatabase", alias = "Clickhouse")]
    Clickhouse,
}

/// Builds a model-level room ID: `{tenantId}-{modelName}-{eventType}`.
pub fn model_room_id(tenant_id: &str, model_name: &str, event_type: ModelEventType) -> String {
    format!("{tenant_id}-{model_name}-{}", event_type.as_str())
}

/// Builds a single-record room ID: `{tenantId}-{modelName}-Create-{modelId.to_lowercase()}`.
pub fn record_room_id(tenant_id: &str, model_name: &str, model_id: &str) -> String {
    format!(
        "{tenant_id}-{model_name}-Create-{}",
        model_id.to_ascii_lowercase()
    )
}

/// Builds a project usage room ID: `{tenantId.to_lowercase()}-ProjectUsage`.
pub fn project_usage_room_id(tenant_id: &str) -> String {
    format!(
        "{}-{PROJECT_USAGE_ROOM_SUFFIX}",
        tenant_id.to_ascii_lowercase()
    )
}

/// Builds a postmortem document room ID:
/// `{tenantId.to_lowercase()}-IncidentPostmortemDocument-{incidentId.to_lowercase()}`.
pub fn postmortem_document_room_id(tenant_id: &str, incident_id: &str) -> String {
    format!(
        "{}-{POSTMORTEM_DOCUMENT_ROOM_TABLE}-{}",
        tenant_id.to_ascii_lowercase(),
        incident_id.to_ascii_lowercase()
    )
}

/// Parsed representation of any OneUptime realtime room name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParsedRoom {
    /// `{tenantId}-{modelName}-{eventType}`
    Model {
        /// Tenant/project UUID.
        tenant_id: String,
        /// Model name (e.g. `"Incident"`).
        model_name: String,
        /// Event kind (`Create` | `Update` | `Delete`).
        event_type: ModelEventType,
    },
    /// `{tenantId}-{modelName}-Create-{modelId}`
    Record {
        /// Tenant/project UUID.
        tenant_id: String,
        /// Model name.
        model_name: String,
        /// Lowercased record UUID.
        model_id: String,
    },
    /// `{tenantId}-ProjectUsage`
    ProjectUsage {
        /// Lowercased tenant/project UUID.
        tenant_id: String,
    },
    /// `{tenantId}-IncidentPostmortemDocument-{incidentId}`
    PostmortemDocument {
        /// Lowercased tenant/project UUID.
        tenant_id: String,
        /// Lowercased incident UUID.
        incident_id: String,
    },
}

#[cfg(any(test, feature = "testkit"))]
impl ParsedRoom {
    /// Returns the tenant/project ID that owns this room (lowercased).
    pub fn tenant_id_lower(&self) -> String {
        match self {
            Self::Model { tenant_id, .. }
            | Self::Record { tenant_id, .. }
            | Self::ProjectUsage { tenant_id }
            | Self::PostmortemDocument { tenant_id, .. } => tenant_id.to_ascii_lowercase(),
        }
    }
}

/// Parses a OneUptime realtime room name into its structured `ParsedRoom` form.
///
/// UUIDs contain 4 hyphens (length 36), so prefix matching on a leading 36-char UUID
/// unambiguously separates `{tenantId}` from the remainder of every room format.
pub fn parse_room_id(room: &str) -> Option<ParsedRoom> {
    if room.len() < 38 || room.as_bytes().get(36) != Some(&b'-') {
        return None;
    }
    let tenant_id = &room[..36];
    if !is_object_id(tenant_id) {
        return None;
    }
    let rest = &room[37..];

    if rest == PROJECT_USAGE_ROOM_SUFFIX {
        return Some(ParsedRoom::ProjectUsage {
            tenant_id: tenant_id.to_ascii_lowercase(),
        });
    }

    if let Some(incident_id) = rest.strip_prefix(&format!("{POSTMORTEM_DOCUMENT_ROOM_TABLE}-")) {
        if is_object_id(incident_id) {
            return Some(ParsedRoom::PostmortemDocument {
                tenant_id: tenant_id.to_ascii_lowercase(),
                incident_id: incident_id.to_ascii_lowercase(),
            });
        }
        return None;
    }

    // Single-record room: `{modelName}-Create-{uuid}`
    if let Some((model_name, model_id)) = rest.split_once("-Create-") {
        if !model_name.is_empty() && is_object_id(model_id) {
            return Some(ParsedRoom::Record {
                tenant_id: tenant_id.to_string(),
                model_name: model_name.to_string(),
                model_id: model_id.to_ascii_lowercase(),
            });
        }
        return None;
    }

    // Model room: `{modelName}-{eventType}`
    let (model_name, event_str) = rest.rsplit_once('-')?;
    if model_name.is_empty() {
        return None;
    }
    let event_type = ModelEventType::parse(event_str)?;
    Some(ParsedRoom::Model {
        tenant_id: tenant_id.to_string(),
        model_name: model_name.to_string(),
        event_type,
    })
}

/// The scope a room is counted under, `<project>:<table>` (`parseRoomScope`): what follows the
/// project's id up to the next `-`, for the rooms of a table's changes and of its records; none
/// for a room that names no table so (the project's usage).
pub fn room_scope(room: &str) -> Option<String> {
    let tenant_id = room_tenant_id(room)?;
    let remainder = room.get(37..)?;
    let table = remainder.split_once('-')?.0;
    (!table.is_empty()).then(|| format!("{tenant_id}:{table}"))
}

/// The project a room belongs to, lowercased (`getTenantIdOfRoom`): every room is named after its
/// project first, an id and `-`, whatever follows it.
pub fn room_tenant_id(room: &str) -> Option<String> {
    let tenant_id = room.get(..36).filter(|id| is_object_id(id))?;
    (room.len() > 37 && room.as_bytes().get(36) == Some(&b'-'))
        .then(|| tenant_id.to_ascii_lowercase())
}

/// Client payload for `ListenToModelEvent` and `StopListenToModelEvent`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenToModelEventPayload {
    /// Model name (e.g. `"Incident"`).
    pub model_name: String,
    /// Database kind (`"Database"` or `"AnalyticsDatabase"`).
    pub model_type: DatabaseType,
    /// Event type (`Create`, `Update`, `Delete`).
    pub event_type: ModelEventType,
    /// Project/tenant UUID.
    pub tenant_id: String,
    /// Optional single record UUID (joins record room when set).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_id: Option<String>,
}

impl ListenToModelEventPayload {
    /// The room the request names (`getRoomIdOfRequest`), if its ids are ids
    /// (`parseListenToModelEventRequest`). The model's name is taken as sent, unless it is longer
    /// than any: whether there is such a model to hear is the provider's to judge, as
    /// `hasPermissionsByModelName` judges.
    pub fn target_room_id(&self) -> Option<String> {
        if !is_object_id(&self.tenant_id) || self.model_name.len() > MAX_MODEL_NAME_BYTES {
            return None;
        }
        match &self.model_id {
            Some(model_id) if !is_object_id(model_id) => None,
            Some(model_id) => Some(record_room_id(&self.tenant_id, &self.model_name, model_id)),
            None => Some(model_room_id(
                &self.tenant_id,
                &self.model_name,
                self.event_type,
            )),
        }
    }
}

/// Client payload for `ListenToProjectUsage` and `StopListenToProjectUsage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListenToProjectUsagePayload {
    /// Project/tenant UUID.
    pub tenant_id: String,
}

impl ListenToProjectUsagePayload {
    /// The project's usage room, if `tenant_id` is an id.
    pub fn target_room_id(&self) -> Option<String> {
        is_object_id(&self.tenant_id).then(|| project_usage_room_id(&self.tenant_id))
    }
}

/// Outcome returned in `ListenToModelEvent` and `ListenToProjectUsage` acks
/// (`ListenToModelEventOutcome.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum JoinOutcome {
    /// Socket joined the requested room.
    Joined,
    /// Access token missing, invalid, expired, blocked, or session ended.
    AuthenticationRequired,
    /// Project requires SSO not present on handshake.
    SsoRequired,
    /// Authenticated user lacks permission for this tenant/model.
    NotAuthorized,
    /// Request payload was malformed.
    InvalidRequest,
    /// Transient backend error during authorization.
    Failed,
}

impl JoinOutcome {
    /// The outcome as Node names it (`ListenToModelEventOutcome`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Joined => "Joined",
            Self::AuthenticationRequired => "AuthenticationRequired",
            Self::SsoRequired => "SsoRequired",
            Self::NotAuthorized => "NotAuthorized",
            Self::InvalidRequest => "InvalidRequest",
            Self::Failed => "Failed",
        }
    }
}

/// Acknowledgement envelope `{ "outcome": ... }` for model/usage room joins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct JoinAnswer {
    /// Join decision outcome.
    pub outcome: JoinOutcome,
}

/// Server->client payload delivered under a model or record room event name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ModelEventWirePayload {
    /// Record ID that changed.
    pub model_id: String,
}

/// Server->client payload for `ProjectRoomsLeft` and `SsoAuthorizationRequired`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProjectTenantPayload {
    /// Affected project/tenant ID.
    pub tenant_id: String,
}

/// Postmortem document refusal codes (`PostmortemDocumentMessages.ts`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostmortemDocumentRefusal {
    /// Malformed payload or invalid base64.
    InvalidRequest,
    /// Session invalid or ended.
    AuthenticationRequired,
    /// Project requires SSO.
    SsoRequired,
    /// User cannot read the incident.
    NotAuthorized,
    /// User may read but not edit the postmortem.
    ReadOnly,
    /// Socket has not joined this postmortem room.
    NotJoined,
    /// Update or document exceeds size caps.
    TooLarge,
    /// Server-side failure.
    Failed,
}

impl std::fmt::Display for PostmortemDocumentRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for PostmortemDocumentRefusal {}

/// Client payload for `JoinPostmortemDocument`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemDocumentJoinRequest {
    /// Project/tenant UUID.
    pub tenant_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Client's Yjs state vector as standard base64 (may be empty `""`).
    pub state_vector: String,
}

impl PostmortemDocumentJoinRequest {
    /// Validates UUIDs and base64 `state_vector` (<= 64 KiB decoded).
    pub fn validate(&self) -> Result<(String, String, Vec<u8>), PostmortemDocumentRefusal> {
        let (tenant, incident) = validate_postmortem_target(&self.tenant_id, &self.incident_id)?;
        let decoded = decode_bounded_base64(&self.state_vector, MAX_POSTMORTEM_STATE_VECTOR_BYTES)?;
        Ok((tenant, incident, decoded))
    }
}

/// Acknowledgement payload for `JoinPostmortemDocument`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PostmortemDocumentJoinAnswer {
    /// Successfully joined postmortem room.
    Joined {
        /// Always `true`.
        #[serde(rename = "isJoined")]
        is_joined: bool,
        /// Whether this member may send document edits.
        #[serde(rename = "canEdit")]
        can_edit: bool,
        /// Missing Yjs update in base64.
        update: String,
        /// Server's Yjs state vector in base64.
        #[serde(rename = "stateVector")]
        state_vector: String,
    },
    /// Join refused.
    Refused {
        /// Always `false`.
        #[serde(rename = "isJoined")]
        is_joined: bool,
        /// Reason for refusal.
        refusal: PostmortemDocumentRefusal,
    },
}

/// Client payload for `PostmortemDocumentUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemDocumentUpdateRequest {
    /// Project/tenant UUID.
    pub tenant_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Base64-encoded Yjs update (<= 4 MiB decoded, non-empty).
    pub update: String,
}

impl PostmortemDocumentUpdateRequest {
    /// Validates UUIDs and base64 `update` (<= 4 MiB decoded, non-empty).
    pub fn validate(&self) -> Result<(String, String, Vec<u8>), PostmortemDocumentRefusal> {
        let (tenant, incident) = validate_postmortem_target(&self.tenant_id, &self.incident_id)?;
        if self.update.is_empty() {
            return Err(PostmortemDocumentRefusal::InvalidRequest);
        }
        let decoded = decode_bounded_base64(&self.update, MAX_POSTMORTEM_UPDATE_BYTES)?;
        Ok((tenant, incident, decoded))
    }
}

/// Acknowledgement payload for `PostmortemDocumentUpdate`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PostmortemDocumentUpdateAnswer {
    /// Edit persisted and broadcast.
    Saved {
        /// Always `true`.
        #[serde(rename = "isSaved")]
        is_saved: bool,
    },
    /// Edit refused.
    Refused {
        /// Always `false`.
        #[serde(rename = "isSaved")]
        is_saved: bool,
        /// Reason for refusal.
        refusal: PostmortemDocumentRefusal,
    },
}

/// Client payload for `PostmortemDocumentAwareness`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemDocumentAwarenessRequest {
    /// Project/tenant UUID.
    pub tenant_id: String,
    /// Incident UUID.
    pub incident_id: String,
    /// Base64-encoded Yjs awareness payload (<= 64 KiB decoded, non-empty).
    pub update: String,
}

impl PostmortemDocumentAwarenessRequest {
    /// Validates UUIDs and base64 awareness payload (<= 64 KiB decoded).
    pub fn validate(&self) -> Result<(String, String, Vec<u8>), PostmortemDocumentRefusal> {
        let (tenant, incident) = validate_postmortem_target(&self.tenant_id, &self.incident_id)?;
        if self.update.is_empty() {
            return Err(PostmortemDocumentRefusal::InvalidRequest);
        }
        let decoded = decode_bounded_base64(&self.update, MAX_POSTMORTEM_AWARENESS_BYTES)?;
        Ok((tenant, incident, decoded))
    }
}

/// Client payload for `LeavePostmortemDocument`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PostmortemDocumentLeaveRequest {
    /// Project/tenant UUID.
    pub tenant_id: String,
    /// Incident UUID.
    pub incident_id: String,
}

impl PostmortemDocumentLeaveRequest {
    /// Validates UUIDs and returns the postmortem room ID.
    pub fn target_room_id(&self) -> Option<String> {
        let (tenant, incident) =
            validate_postmortem_target(&self.tenant_id, &self.incident_id).ok()?;
        Some(postmortem_document_room_id(&tenant, &incident))
    }
}

/// Event kind delivered inside a postmortem room.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PostmortemDocumentEventKind {
    /// Persistent Yjs document update.
    Update,
    /// Ephemeral cursor/presence awareness update.
    Awareness,
}

/// Server->client payload delivered under `{tenantId}-IncidentPostmortemDocument-{incidentId}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PostmortemDocumentEvent {
    /// `Update` or `Awareness`.
    pub kind: PostmortemDocumentEventKind,
    /// Base64-encoded Yjs payload.
    pub update: String,
}

/// The postmortem a request names, its ids in lower case (`readTarget`).
fn validate_postmortem_target(
    tenant_id: &str,
    incident_id: &str,
) -> Result<(String, String), PostmortemDocumentRefusal> {
    if !is_object_id(tenant_id) || !is_object_id(incident_id) {
        return Err(PostmortemDocumentRefusal::InvalidRequest);
    }
    Ok((
        tenant_id.to_ascii_lowercase(),
        incident_id.to_ascii_lowercase(),
    ))
}

/// The bytes of a request's base64 field (`readBase64Field`): base64 as a page sends it, of at
/// most `max_bytes` decoded, counted before decoding (`getBase64DecodedLength`). Anything else
/// is not a request of its kind: `InvalidRequest`, as Node answers for one too large as well.
fn decode_bounded_base64(
    encoded: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, PostmortemDocumentRefusal> {
    let padding = (encoded.len() - encoded.trim_end_matches('=').len()).min(2);
    if (encoded.len() * 3 / 4).saturating_sub(padding) > max_bytes {
        return Err(PostmortemDocumentRefusal::InvalidRequest);
    }
    PAGE_BASE64
        .decode(encoded)
        .map_err(|_| PostmortemDocumentRefusal::InvalidRequest)
}
