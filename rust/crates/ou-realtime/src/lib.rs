//! Wire-compatible Socket.IO v4 / Engine.IO v4 realtime server (`/realtime/socket`),
//! OneUptime room & event protocol, access control, session tracking, and dual
//! single-node / HA `ou-cache` pub/sub fan-out (`ou-realtime`).

pub mod access;
pub mod bus;
pub mod collaborative_document;
pub mod events;
pub mod postmortem;
pub mod protocol;
pub mod provider;
pub mod rooms;
pub mod server;

pub use access::{
    AccessChange, AccessChangeEnvelope, AnalyticsReadScope, AnalyticsRealtimeAccess, AudienceQuery,
    AuthProviderError, HandshakeAuthResult, HandshakeCredentials, ManualRealtimeClock,
    PostmortemAccess, RealtimeAudience, RealtimeAuthProvider, RealtimeClock, RealtimeJoinAccess,
    RealtimeReader, RealtimeReaderIdentity, RealtimeReaders, RealtimeSessions,
    RealtimeSocketSession, SessionFacts, SessionLengthRule, SessionLengths, SystemRealtimeClock,
    ACCESS_CHANGES_CHANNEL, AUDIENCE_MAX_RUNNING, AUDIENCE_MAX_RUNNING_PER_PROJECT,
    DEFAULT_SESSION_IDLE_TIMEOUT_MS, MAX_SESSIONS_PER_MESSAGE, READER_CACHE_MAX_ENTRIES,
    READER_CACHE_TTL_MS, SESSION_ENDED_MEMORY_MS, SESSION_MAX_ENDED_ENTRIES,
    SESSION_RENEWAL_NOTICE_MS,
};
pub use bus::{
    tag_of, waiting_events, ActiveRoomRegistry, BatchKey, ClusterMessage, EngineAnswer,
    ModelEventBatcher, RealtimeBus, RealtimeBusBackend, MAX_EVENTS_PER_DELIVERY,
    MAX_WAITING_EVENTS, REALTIME_CLUSTER_CHANNEL,
};
pub use collaborative_document::{
    apply_document_to_y_fragment, apply_markdown_to_ydoc, create_document, create_text_node,
    create_ydoc_from_markdown, create_ydoc_from_state, document_to_markdown, encode_ydoc_state,
    get_document_plain_text, get_mention_context, get_mentioned_ids, get_mentioned_ids_from_state,
    get_mentioned_ids_inserted_by, group_mentions_by_author, is_document_empty,
    mark_name_from_attribute, markdown_table_cell, markdown_to_document,
    merge_markdown_into_y_fragment, merge_note_into_state, rebase_editing_started_markdown,
    to_mentioned_by_user_ids_json, walk_document, ydoc_to_document, ydoc_to_markdown,
    yfragment_to_document, DocumentMark, DocumentNode, MergedPostmortemNote,
    PostmortemMentionsByAuthor, MAX_BLOCK_COMPARISONS, MAX_HEADING_LEVEL, MIN_HEADING_LEVEL,
};
pub use events::{
    realtime_events_on, sends_realtime_event, ReadersBeforeWrite, RealtimeEventsOn,
    RealtimeModelEventEmitter, ANALYTICS_REALTIME_EVENT_MODELS, BEFORE_WRITE_DECISION_TIMEOUT,
    REALTIME_EVENT_MODELS,
};
pub use postmortem::{
    adds_content, adds_content_beyond, empty_note_document, is_known_to_document,
    is_postmortem_editor_write_source, is_same_document_state, pick_color_for_name,
    read_awareness_update, read_known_document_state, with_awareness_person, write_awareness_left,
    write_awareness_update, AwarenessEntry, AwarenessOwnershipStore, AwarenessOwnershipTracker,
    AwarenessPerson, ClosedPostmortemEditingSession, PgPostmortemDocumentStore,
    PostmortemDocumentKnownState, PostmortemDocumentLimits, PostmortemDocumentOpening,
    PostmortemDocumentStore, PostmortemFeedCreated, PostmortemFeedNotifier,
    PostmortemMentionDispatch, PostmortemMentionNotifier, PostmortemSettleResult,
    PostmortemWriteBack, ReleasedRoomAwareness, COLLABORATIVE_DOCUMENT_FIELD, DISTINCT_COLORS,
    MAX_AWARENESS_CLIENTS_PER_UPDATE, MAX_POSTMORTEM_DOCUMENTS_PER_SETTLE_RUN,
    MAX_POSTMORTEM_DOCUMENT_BYTES, POSTMORTEM_AWARENESS_CLAIM_KEY_PREFIX,
    POSTMORTEM_AWARENESS_CLAIM_REFRESH_INTERVAL_MS, POSTMORTEM_AWARENESS_CLAIM_TTL_MS,
    POSTMORTEM_EDITING_SESSION_IDLE_MS, POSTMORTEM_EDITOR_WRITE_SOURCE,
    POSTMORTEM_EDIT_LOG_FOLD_BYTES, POSTMORTEM_EDIT_LOG_FOLD_EDITS,
    POSTMORTEM_SESSION_CLOSE_GRACE_MS, POSTMORTEM_WRITE_BACK_MAX_WAIT_MS,
    POSTMORTEM_WRITE_BACK_QUIET_MS, POSTMORTEM_WRITE_SOURCE_KEY,
};
#[cfg(any(test, feature = "testkit"))]
pub use postmortem::{
    InMemoryPostmortemDocumentStore, InMemoryPostmortemFeedItem, InMemoryPostmortemVersion,
};
pub use protocol::{
    EngineOpenPayload, EnginePacket, ProtocolError, SocketPacket, DEFAULT_MAX_PAYLOAD_BYTES,
    DEFAULT_PING_INTERVAL_MS, DEFAULT_PING_TIMEOUT_MS, ENGINE_IO_POLLING_SEPARATOR,
    ENGINE_IO_VERSION,
};
pub use provider::{
    PgRealtimeAuthProvider, RealtimeAuthSources, SessionLengthsSource, INCIDENT_TABLE,
};
pub use rooms::{
    client_events, model_room_id, parse_room_id, postmortem_document_room_id,
    project_usage_room_id, record_room_id, room_scope, room_tenant_id, server_events, DatabaseType,
    JoinAnswer, JoinOutcome, ListenToModelEventPayload, ListenToProjectUsagePayload,
    ModelEventType, ModelEventWirePayload, ParsedRoom, PostmortemDocumentAwarenessRequest,
    PostmortemDocumentEvent, PostmortemDocumentEventKind, PostmortemDocumentJoinAnswer,
    PostmortemDocumentJoinRequest, PostmortemDocumentLeaveRequest, PostmortemDocumentRefusal,
    PostmortemDocumentUpdateAnswer, PostmortemDocumentUpdateRequest, ProjectTenantPayload,
    MAX_POSTMORTEM_AWARENESS_BYTES, MAX_POSTMORTEM_STATE_VECTOR_BYTES, MAX_POSTMORTEM_UPDATE_BYTES,
    POSTMORTEM_DOCUMENT_ROOM_TABLE, PROJECT_USAGE_ROOM_SUFFIX,
};
pub use server::{
    publish_external_postmortem_change, publish_postmortem_settle_effects, EngineTimings,
    PostmortemWriteBackTimings, RealtimeServer, RealtimeServerBuilder, SocketLimits,
    DEFAULT_MAX_OUTBOUND_QUEUE_LEN, DEFAULT_MAX_ROOMS_PER_SOCKET, REALTIME_SOCKET_PATH,
};
