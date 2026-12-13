//! Generic OneUptime `BaseAPI` router factory and authentication middleware (`ou-base-api`).
//!
//! Automatically mounts CRUD, pagination, CSV export, `count`, `count-by-group`,
//! `markdown-files`, `record-ownership`, and `move` (`MoveInList`) endpoints for all
//! 659 CRUD-enabled PostgreSQL models generated in `ou-schema-ir`.

pub mod auth;
mod js;
pub mod pg_auth;
pub mod record_ownership;
pub mod router;
pub mod session_length;
pub mod session_token;
pub mod signing_key;

pub use auth::{
    authenticate_request, extract_cookie_value, extract_project_id_raw, extract_user_access_token,
    resolve_caller, resolve_user_middleware, AuthRefusal, AuthRequestInput, AuthResolver,
    InMemoryAuthResolver, McpDelegationClaims, ProjectAuthState, ProjectPlan, RefusedBy,
    ResolvedApiKey, SsoCheckStatus, UserSessionClaims, COOKIE_USER_TOKEN, HEADER_MCP_DELEGATION,
    HEADER_PROJECT_ID, MASTER_API_KEY_AUDIT_NAME,
};
pub use pg_auth::{
    AccessChange, AccessChangeAnnouncer, AuthClock, PgAuthResolver, PgAuthSettings,
    SubscriptionPlan, SystemClock, ACCESS_CHANGES_CHANNEL,
};
pub use router::{
    render_rows_as_csv, BaseApiConfig, BaseApiRouter, BaseApiState, MarkdownFileEntry,
    MarkdownFilesResolver, MountedRouteSummary, NoopMarkdownFilesResolver,
};
