//! Generic OneUptime `BaseAPI` router factory and authentication middleware (`ou-base-api`).
//!
//! Automatically mounts CRUD, pagination, CSV export, `count`, `count-by-group`,
//! `markdown-files`, `record-ownership`, and `move` (`MoveInList`) endpoints for all
//! 659 CRUD-enabled PostgreSQL models generated in `ou-schema-ir`.

pub mod archivable_usage;
pub mod auth;
pub mod file_response;
mod js;
pub mod markdown_files;
pub mod method_adds;
pub mod permission_snapshot;
pub mod pg_auth;
pub mod record_ownership;
pub mod router;
pub mod session_length;
pub mod session_token;
pub mod signing_key;
pub mod wire_response;
mod with_text;

#[cfg(any(test, feature = "testkit"))]
pub use auth::InMemoryAuthResolver;
pub use auth::{
    authenticate_request, extract_cookie_value, extract_project_id_raw, extract_user_access_token,
    projects_awaiting_sso_sign_in, read_project_plans, resolve_caller, resolve_user_middleware,
    AuthRefusal, AuthRequestInput, AuthResolver, McpDelegationClaims, ProjectAuthState,
    ProjectPlan, RefusedBy, ResolvedApiKey, SsoCheckStatus, SsoEvidence, SsoShown,
    UserSessionClaims, COOKIE_USER_TOKEN, HEADER_MCP_DELEGATION, HEADER_PROJECT_ID,
    MASTER_API_KEY_AUDIT_NAME,
};
pub use markdown_files::{
    read_record_files, record_not_found, MarkdownFile, MarkdownFileLeftOut,
    MarkdownFileLeftOutReason, MarkdownFileReference, MarkdownFiles, MarkdownFilesResolver,
    PgMarkdownFilesResolver, MARKDOWN_FILES_MAX_COUNT, MARKDOWN_FILES_MAX_REFERENCES,
    MARKDOWN_FILES_MAX_TOTAL_SIZE_IN_BYTES, MARKDOWN_FILE_MAX_SIZE_IN_BYTES,
};
pub use method_adds::{NotificationMethodAddLimit, TABLES_WHOSE_ADDS_ARE_COUNTED};
pub use permission_snapshot::{
    attach_permission_hash_headers, permission_snapshot_router, serialize_global_snapshot,
    serialize_project_snapshot, SerializedPermissionSnapshot, GLOBAL_PERMISSIONS_HASH_HEADER,
    PERMISSION_SNAPSHOT_ROUTE, PROJECT_PERMISSIONS_HASH_HEADER,
};
pub use pg_auth::{
    announce_access_change, heard_access_change, AccessChange, AccessChangeAnnouncer, AuthClock,
    PgAuthResolver, PgAuthSettings, SubscriptionPlan, SystemClock, ACCESS_CHANGES_CHANNEL,
    PERMISSION_MARK_KEYS_START,
};
#[cfg(any(test, feature = "testkit"))]
pub use router::BaseApiConfig;
pub use router::{
    model_named_with_capitals, page_asked, render_rows_as_csv, render_rows_as_csv_for_table,
    BaseApiRouter, BaseApiState, BeforeSend, CreateGate, CreateRefusal, MountedRouteSummary,
    WriteWarnings, Written,
};
pub use with_text::WithText;
