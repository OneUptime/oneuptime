//! Wire-compatible Socket.IO v4 / Engine.IO v4 realtime server (`/realtime/socket`),
//! OneUptime room & event protocol, access control, session tracking, and dual
//! single-node / HA `ou-cache` pub/sub fan-out (`ou-realtime`).

pub mod access;
pub mod bus;
pub mod protocol;
pub mod rooms;
pub mod server;

pub use access::{
    AccessChange, AccessChangeEnvelope, AudienceQuery, AuthProviderError, HandshakeAuthResult,
    HandshakeCredentials, ManualRealtimeClock, PostmortemAccess, RealtimeAudience,
    RealtimeAuthProvider, RealtimeClock, RealtimeJoinAccess, RealtimeReader,
    RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions, RealtimeSocketSession, SessionFacts,
    SessionLengthRule, SessionLengths, SystemRealtimeClock, ACCESS_CHANGES_CHANNEL,
    AUDIENCE_MAX_RUNNING, AUDIENCE_MAX_RUNNING_PER_PROJECT, DEFAULT_SESSION_IDLE_TIMEOUT_MS,
    MAX_SESSIONS_PER_MESSAGE, READER_CACHE_MAX_ENTRIES, READER_CACHE_TTL_MS,
    SESSION_ENDED_MEMORY_MS, SESSION_MAX_ENDED_ENTRIES, SESSION_RENEWAL_NOTICE_MS,
};
pub use bus::{
    ActiveRoomRegistry, BatchKey, ClusterMessage, ModelEventBatcher, RealtimeBus,
    RealtimeBusBackend, MAX_EVENTS_PER_DELIVERY, MAX_WAITING_EVENTS, REALTIME_CLUSTER_CHANNEL,
};
pub use protocol::{
    EngineOpenPayload, EnginePacket, ProtocolError, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
pub use rooms::{
    client_events, model_room_id, parse_room_id, postmortem_document_room_id,
    project_usage_room_id, record_room_id, room_tenant_id, server_events, DatabaseType, JoinAnswer,
    JoinOutcome, ListenToModelEventPayload, ListenToProjectUsagePayload, ModelEventType,
    ModelEventWirePayload, ParsedRoom, PostmortemDocumentAwarenessRequest, PostmortemDocumentEvent,
    PostmortemDocumentEventKind, PostmortemDocumentJoinAnswer, PostmortemDocumentJoinRequest,
    PostmortemDocumentLeaveRequest, PostmortemDocumentRefusal, PostmortemDocumentUpdateAnswer,
    PostmortemDocumentUpdateRequest, ProjectTenantPayload, MAX_POSTMORTEM_AWARENESS_BYTES,
    MAX_POSTMORTEM_STATE_VECTOR_BYTES, MAX_POSTMORTEM_UPDATE_BYTES, POSTMORTEM_DOCUMENT_ROOM_TABLE,
    PROJECT_USAGE_ROOM_SUFFIX,
};
pub use server::{
    InMemoryPostmortemDocumentStore, PostmortemDocumentStore, RealtimeServer, REALTIME_SOCKET_PATH,
};
