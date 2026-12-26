//! Wave 1 (`#13739`) — `FileAPI`, `CustomFieldFileAPI`, `GlobalConfigAPI`, `IPWhitelistAPI`,
//! `CustomFieldDefinitionAPI`, `NotificationAPI`, `DomainAPI`, `AcmeChallengeAPI`, and
//! `GitHubAPI`.

pub(super) use crate::custom_domains::{
    self, CustomDomainDnsCheckResult, DnsRecordCheck, DnsRecordCheckOutcome, DnsRecordType,
};
pub(super) use crate::github;
pub(super) use crate::project_defaults::projects_choose_call_voice;
pub(super) use crate::reauthentication;
pub(super) use crate::sign_in_clearing;
pub(super) use crate::state::{
    CoreDomainState, GitHubConnectStateRecord, GlobalConfigState, ServerAlertDestination,
    StoredFileRecord, UserRecord,
};
pub(super) use crate::users::iso_millis;
pub(super) use crate::{
    assert_authenticated_project_member, assert_credential_can_write, assert_credentials_present,
    assert_master_admin, assert_master_admin_or_master_api_key, assert_permitted_in_project,
    assert_reads_project_records, assert_tenant_scoped, authenticate, generate_random_secret_uuid,
    holds_any_of, holds_any_project_permission, is_project_member, master_api_key_hash,
    no_cache_json, no_store_json, parse_json_object, parse_uuid, secret_hint, DomainError,
};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Path, Query, State};
pub(super) use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post};
pub(super) use axum::{Json, Router};
pub(super) use chrono::Utc;
pub(super) use ou_base_api::session_token::is_uuid_text;
pub(super) use ou_base_api::HEADER_PROJECT_ID;
pub(super) use ou_config::EnvSource;
pub(super) use ou_db_pg::server_products::{
    parse_server_products_starting_value, preset_of, server_products_off, switchable_products,
    ProductKey, ServerProductsPreset, ServerProductsSettings, SERVER_PRODUCTS_ENV_VAR,
    TELEMETRY_INGESTION_PRODUCTS,
};
pub(super) use ou_db_pg::table_permission::{
    check_model_permissions, check_table_level_permissions, ModelPermissions, CODE_REPOSITORY,
};
pub(super) use ou_db_pg::typed_values::refused_value;
pub(super) use ou_db_pg::{
    find_table, plan_required_message, DatabaseRequestType, InteractionProps, PlanType, UserType,
};
pub(super) use ou_notifications::telephony_config::ServerTelephonyConfig;
pub(super) use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayPayloadInput, TelephonyProviderKind,
};
pub(super) use ou_notifications::webhook_address::mask_webhook_address;
pub(super) use ou_wire::{deserialize_value, ObjectType, WireValue, HEADER_TENANT_ID};
pub(super) use ou_workers::executors::server_alert_card::{
    destination_from_input, destination_problem, destination_server_problem, destination_to_stored,
    is_full, is_valid_uuid, problems,
};
pub(super) use ou_workers::executors::server_alert_destinations::{
    read_destinations, DestinationKind,
};
pub(super) use ou_workers::executors::server_alert_test::test_answer;
pub(super) use ou_workers::executors::sign_in_settings_cleared::SignInSettingsClearedBy;
pub(super) use serde_json::{json, Map, Value};
pub(super) use std::collections::{BTreeMap, HashMap};
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

/// What a project whose subscription is unpaid is told (Node's
/// `BillingPermissions`).
pub use ou_db_pg::SUBSCRIPTION_UNPAID_MESSAGE;

mod global_config;
mod project_settings;

pub(crate) use global_config::*;
pub use project_settings::*;

/// Exact 404 message returned by `FileAPI` and `CustomFieldFileAPI`.
pub const FILE_NOT_FOUND_MESSAGE: &str = "File not found";

/// Exact message returned when custom domains are disabled on the installation.
pub const CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE: &str = "Custom Domains not enabled for this OneUptime installation. Please contact your server admin to enable this feature.";

/// Why nobody is signed out for having signed in without SSO while the
/// server does not require it (Node's
/// `SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE`).
pub const SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE: &str = "Single sign-on is not required, so people signed in with a password would sign in again with it at once. Turn on Require SSO to Sign In first.";

/// Why nobody's saved sign-in settings are cleared while the server does not
/// require SSO (Node's `CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE`).
pub const CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE: &str = "Single sign-on is not required, so these passwords and second steps still sign people in. Turn on Require SSO to Sign In first.";

/// Uniform message returned for missing, cross-project, or out-of-scope custom domains.
pub const DOMAIN_NOT_CHANGEABLE_MESSAGE: &str =
    "The domain does not exist, or you do not have permission to change it.";

/// All 14 record kinds supporting custom fields (`CustomFieldRecordKinds.ts`).
pub const CUSTOM_FIELD_RECORD_KINDS: &[&str] = &[
    "incident",
    "incident-template",
    "alert",
    "monitor",
    "monitor-template",
    "scheduled-maintenance",
    "scheduled-maintenance-template",
    "status-page",
    "on-call-duty-policy",
    "team",
    "team-member",
    "inventory-item",
    "security-case",
    "service",
];

/// All 11 custom field definition tables mounted with `CustomFieldDefinitionAPI`:
/// each route's path, with the table of the fields it serves.
pub const CUSTOM_FIELD_DEFINITION_TABLES: &[(&str, &str)] = &[
    ("/incident-custom-field", "IncidentCustomField"),
    ("/alert-custom-field", "AlertCustomField"),
    ("/monitor-custom-field", "MonitorCustomField"),
    (
        "/scheduled-maintenance-custom-field",
        "ScheduledMaintenanceCustomField",
    ),
    ("/status-page-custom-field", "StatusPageCustomField"),
    (
        "/on-call-duty-policy-custom-field",
        "OnCallDutyPolicyCustomField",
    ),
    ("/service-custom-field", "ServiceCustomField"),
    ("/inventory-item-custom-field", "InventoryItemCustomField"),
    ("/team-custom-field", "TeamCustomField"),
    ("/team-member-custom-field", "TeamMemberCustomField"),
    ("/security-case-custom-field", "SecurityCaseCustomField"),
];

/// The routes Node mounts on `/` as well as `/api`: `IPWhitelistAPI`'s.
pub(crate) fn root_routes() -> Router<Arc<CoreDomainState>> {
    Router::new().route("/ip-whitelist", get(get_ip_whitelist))
}

/// Mounts all Files, Custom Fields, GlobalConfig, IPWhitelist, Notification, Domain, ACME & GitHub routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new()
        // FileAPI (access-token registered alongside imageId; Axum matches literal segments first)
        .route("/file/image/access-token/{token}", get(get_image_by_token))
        .route("/file/image/{imageId}", get(get_public_image_by_id))
        // CustomFieldFileAPI
        .route(
            "/custom-field-file/{projectId}/{recordKind}/{recordId}/{fileId}",
            get(download_custom_field_file),
        )
        // GlobalConfigAPI
        .route("/global-config/vars", get(global_config_vars))
        .route(
            "/global-config/sending-status",
            get(global_config_sending_status),
        )
        .route(
            "/global-config/messaging-channel-status",
            get(global_config_messaging_channel_status),
        )
        .route("/global-config/email-log", get(global_config_email_log))
        .route(
            "/global-config/sessions-without-sso",
            get(global_config_sessions_without_sso),
        )
        .route(
            "/global-config/sessions-without-sso/end",
            post(global_config_end_sessions_without_sso),
        )
        .route(
            "/global-config/saved-sign-in-settings",
            get(global_config_saved_sign_in_settings),
        )
        .route(
            "/global-config/saved-sign-in-settings/clear",
            post(global_config_clear_saved_sign_in_settings),
        )
        .route(
            "/global-config/setup-checklist",
            get(global_config_setup_checklist),
        )
        .route(
            "/global-config/setup-checklist/choice",
            post(global_config_setup_checklist_choice),
        )
        .route(
            "/global-config/setup-checklist/hide",
            post(global_config_setup_checklist_hide),
        )
        .route(
            "/global-config/resolved-record-retention/projects-reached",
            get(global_config_retention_projects_reached),
        )
        .route(
            "/global-config/twilio-environment",
            get(global_config_twilio_environment),
        )
        .route(
            "/global-config/email-environment",
            get(global_config_email_environment),
        )
        .route(
            "/global-config/update-status",
            get(global_config_update_status),
        )
        .route(
            "/global-config/call-and-sms-gateway/test",
            post(global_config_test_call_sms_gateway),
        )
        .route(
            "/global-config/server-alerts",
            get(global_config_server_alerts),
        )
        .route(
            "/global-config/server-alerts/test",
            post(global_config_test_server_alerts),
        )
        .route(
            "/global-config/server-alerts/destinations",
            get(global_config_list_alert_destinations).post(global_config_add_alert_destination),
        )
        .route(
            "/global-config/server-alerts/destinations/remove",
            post(global_config_remove_alert_destination),
        )
        .route(
            "/global-config/server-alerts/destinations/test",
            post(global_config_test_alert_destination),
        )
        .route(
            "/global-config/server-products",
            get(global_config_get_server_products).post(global_config_set_server_products),
        )
        .route(
            "/global-config/master-api-key",
            get(global_config_get_master_api_key).post(global_config_rotate_master_api_key),
        )
        // IPWhitelistAPI (also mounted at the root)
        .merge(root_routes())
        // AcmeChallengeAPI: the one path Node serves. A request for
        // `/.well-known/acme-challenge/...` reaches it only as nginx
        // rewrites it to this one.
        .route(
            "/acme-challenge/.well-known/{token}",
            get(get_acme_challenge),
        )
        // NotificationAPI
        .route("/notification/recharge", post(notification_recharge))
        .route(
            "/notification/auto-recharge-state",
            get(notification_auto_recharge_state),
        )
        // DomainAPI
        .route("/domain/check-txt/{id}", get(domain_check_txt))
        // GitHubAPI
        .route("/github/auth/callback", get(github_auth_callback))
        .route("/github/install-url", get(github_install_url))
        .route(
            "/github/connect-existing-url",
            get(github_connect_existing_url),
        )
        .route(
            "/github/installation-choices",
            get(github_installation_choices),
        )
        .route("/github/webhook", post(github_webhook))
        .route("/gitlab/webhook", post(gitlab_webhook))
        .route(
            "/gitlab/webhook/{codeRepositoryId}",
            post(gitlab_webhook_by_id),
        )
        .route("/forgejo/webhook", post(forgejo_webhook))
        .route(
            "/forgejo/webhook/{codeRepositoryId}",
            post(forgejo_webhook_by_id),
        )
        .route("/gitea/webhook", post(gitea_webhook))
        .route(
            "/gitea/webhook/{codeRepositoryId}",
            post(gitea_webhook_by_id),
        );

    // Mount all 11 CustomFieldDefinitionAPI option-usage routes (GET & POST).
    for &fields in CUSTOM_FIELD_DEFINITION_TABLES {
        let route_path = format!("{}/{{id}}/option-usage", fields.0);
        router = router.route(
            &route_path,
            get(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>| async move {
                    handle_option_usage(st, fields, id, headers, qp).await
                },
            )
            .post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>| async move {
                    handle_option_usage(st, fields, id, headers, qp).await
                },
            ),
        );
    }

    router
}

// ============================================================================
// FileAPI & CustomFieldFileAPI
// ============================================================================

/// Raster images, which carry no script: sent back as their type and shown
/// in the page (Node's `SAFE_IMAGE_MIME_TYPES`, `Utils/Response.ts`). Not
/// SVG, which is a document, nor PDF, which runs scripts of its own.
const SAFE_IMAGE_MIME_TYPES: &[&str] = &[
    "image/png",
    "image/jpeg",
    "image/gif",
    "image/webp",
    "image/x-icon",
    "image/bmp",
    "image/tiff",
    "image/avif",
    "image/heic",
    "image/jpg",
    "image/pjpeg",
    "image/vnd.microsoft.icon",
    "image/x-ms-bmp",
];

/// Browser-playable videos, shown in the page as raster images are (Node's
/// `SAFE_VIDEO_MIME_TYPES`).
const SAFE_VIDEO_MIME_TYPES: &[&str] = &[
    "video/mp4",
    "video/webm",
    "video/quicktime",
    "video/ogg",
    "video/x-m4v",
];

/// The other types Node knows (its `MimeType` enum): sent back as they are,
/// but always downloaded.
const DOWNLOADED_MIME_TYPES: &[&str] = &[
    "audio/aac",
    "image/svg+xml",
    "application/pdf",
    "application/msword",
    "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
    "text/plain",
    "text/markdown",
    "text/csv",
    "application/rtf",
    "application/vnd.oasis.opendocument.text",
    "application/json",
    "application/zip",
    "application/vnd.ms-excel",
    "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
    "application/vnd.oasis.opendocument.spreadsheet",
    "application/vnd.ms-powerpoint",
    "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    "application/vnd.oasis.opendocument.presentation",
    "application/vnd.tcpdump.pcap",
];

/// What a type Node does not know goes out as: opaque bytes, never a page.
const FALLBACK_MIME_TYPE: &str = "application/octet-stream";

/// What every served file carries so that, opened on its own, it has no
/// origin, runs no script and cannot be framed (Node's `setFileHeaders`).
const FILE_CONTENT_SECURITY_POLICY: &str =
    "sandbox; script-src 'none'; object-src 'none'; frame-ancestors 'none'";

/// Node cuts a file's name at 100 UTF-16 code units (`String.slice`).
const MAX_FILE_NAME_UNITS: usize = 100;

/// The type a stored file goes out as (Node's `Response.getSafeFileType`).
/// The stored type is whatever its uploader said, and sending back
/// "text/html" would run the file as a page on OneUptime's own origin, so
/// only a type Node knows is sent back.
fn safe_file_type(stored: &str) -> &'static str {
    let normalized = stored.trim().to_ascii_lowercase();
    SAFE_IMAGE_MIME_TYPES
        .iter()
        .chain(SAFE_VIDEO_MIME_TYPES)
        .chain(DOWNLOADED_MIME_TYPES)
        .find(|known| **known == normalized)
        .copied()
        .unwrap_or(FALLBACK_MIME_TYPE)
}

/// `disposition; filename="…"; filename*=UTF-8''…` (RFC 6266), as Node's
/// `Response.getContentDisposition` writes it: the name trimmed and cut at
/// 100 UTF-16 units (a character the cut would split is left out), or
/// "download"; once as ASCII for old clients, every character but letters,
/// digits, `.`, `_` and `-` an underscore for each of its UTF-16 units, as
/// JavaScript's replace makes them; and once whole, percent-encoded as
/// `encodeURIComponent` and Node's escape of `!'()*` leave it. Neither can
/// close the quoted string or split the header.
fn content_disposition(disposition: &str, name: &str) -> String {
    let mut file_name = String::new();
    let mut units = 0;
    for c in name.trim().chars() {
        units += c.len_utf16();
        if units > MAX_FILE_NAME_UNITS {
            break;
        }
        file_name.push(c);
    }
    if file_name.is_empty() {
        file_name.push_str("download");
    }
    let ascii: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c.to_string()
            } else {
                "_".repeat(c.len_utf16())
            }
        })
        .collect();
    let encoded: String = file_name
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
                char::from(b).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    format!("{disposition}; filename=\"{ascii}\"; filename*=UTF-8''{encoded}")
}

/// Parsed single-byte-range header result (`#14421` Finding 8, RFC 9110 §14.1.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ByteRange {
    /// Inclusive byte range `[start, end]` within the file.
    Valid { start: usize, end: usize },
    /// Range header was syntactically valid `bytes=...` but outside the file size (`416`).
    Unsatisfiable,
    /// No `Range` header, non-`bytes` unit, or multi-range request: serve `200 OK`.
    Ignore,
}

fn safe_range_integer(digits: &str) -> Option<usize> {
    const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
    digits
        .parse::<u64>()
        .ok()
        .filter(|value| *value <= MAX_SAFE_INTEGER)
        .and_then(|value| usize::try_from(value).ok())
}

/// Parses one `bytes=start-end` HTTP `Range` header for a file of `total` bytes
/// (matching Node's `Response.sendFileResponse` & `ou-domain-platform::file_response`).
pub fn parse_byte_range(range: Option<&str>, total: usize) -> ByteRange {
    let Some(trimmed) = range.map(str::trim).filter(|r| !r.is_empty()) else {
        return ByteRange::Ignore;
    };
    if trimmed.contains(',') {
        return ByteRange::Ignore;
    }
    let Some(spec) = trimmed
        .get(..6)
        .filter(|prefix| prefix.eq_ignore_ascii_case("bytes="))
        .map(|_| &trimmed[6..])
    else {
        return ByteRange::Ignore;
    };
    let Some((start, end)) = spec.split_once('-') else {
        return ByteRange::Ignore;
    };
    let is_digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !is_digits(start) || !is_digits(end) || (start.is_empty() && end.is_empty()) {
        return ByteRange::Ignore;
    }
    if total == 0 {
        return ByteRange::Unsatisfiable;
    }
    if start.is_empty() {
        return match safe_range_integer(end).filter(|suffix| *suffix > 0) {
            Some(suffix) => ByteRange::Valid {
                start: total.saturating_sub(suffix),
                end: total - 1,
            },
            None => ByteRange::Unsatisfiable,
        };
    }
    let Some(first) = safe_range_integer(start).filter(|first| *first < total) else {
        return ByteRange::Unsatisfiable;
    };
    if end.is_empty() {
        return ByteRange::Valid {
            start: first,
            end: total - 1,
        };
    }
    match safe_range_integer(end).filter(|last| *last >= first) {
        Some(last) => ByteRange::Valid {
            start: first,
            end: last.min(total - 1),
        },
        None => ByteRange::Unsatisfiable,
    }
}

/// A stored file as Node's `Response.sendFileResponse` sends it: its type
/// made safe; nosniff, a sandboxing policy and no framing, so a crafted file
/// never runs as a page on OneUptime's origin; shown in the page only when it
/// is a raster image or a playable video and not asked for as an attachment,
/// downloaded otherwise; with HTTP `Range` / `206 Partial Content` +
/// `Accept-Ranges: bytes` support so Safari/iOS play uploaded videos (`#14421` Finding 8).
pub(crate) fn build_file_response(
    file: &StoredFileRecord,
    as_attachment: bool,
    is_public: bool,
    request_headers: &HeaderMap,
) -> Response {
    let file_type = safe_file_type(&file.mime_type);
    let shows_inline = !as_attachment
        && (SAFE_IMAGE_MIME_TYPES.contains(&file_type)
            || SAFE_VIDEO_MIME_TYPES.contains(&file_type));
    let disposition = if shows_inline { "inline" } else { "attachment" };
    let cache_control = if as_attachment {
        "no-store, no-cache, must-revalidate"
    } else if is_public {
        "public, max-age=86400"
    } else {
        "private, no-store"
    };
    let total = file.bytes.len();
    let range_header = request_headers
        .get(header::RANGE)
        .and_then(|value| value.to_str().ok());

    match parse_byte_range(range_header, total) {
        ByteRange::Unsatisfiable => (
            StatusCode::RANGE_NOT_SATISFIABLE,
            [
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_RANGE, format!("bytes */{total}")),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    FILE_CONTENT_SECURITY_POLICY.to_string(),
                ),
                (header::X_FRAME_OPTIONS, "DENY".to_string()),
                (header::CACHE_CONTROL, cache_control.to_string()),
            ],
            Vec::<u8>::new(),
        )
            .into_response(),
        ByteRange::Valid { start, end } => {
            let slice = file.bytes[start..=end].to_vec();
            (
                StatusCode::PARTIAL_CONTENT,
                [
                    (header::CONTENT_TYPE, file_type.to_string()),
                    (
                        header::CONTENT_DISPOSITION,
                        content_disposition(disposition, &file.name),
                    ),
                    (header::ACCEPT_RANGES, "bytes".to_string()),
                    (
                        header::CONTENT_RANGE,
                        format!("bytes {start}-{end}/{total}"),
                    ),
                    (header::CONTENT_LENGTH, slice.len().to_string()),
                    (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                    (
                        header::CONTENT_SECURITY_POLICY,
                        FILE_CONTENT_SECURITY_POLICY.to_string(),
                    ),
                    (header::X_FRAME_OPTIONS, "DENY".to_string()),
                    (header::CACHE_CONTROL, cache_control.to_string()),
                ],
                slice,
            )
                .into_response()
        }
        ByteRange::Ignore => (
            StatusCode::OK,
            [
                (header::CONTENT_TYPE, file_type.to_string()),
                (
                    header::CONTENT_DISPOSITION,
                    content_disposition(disposition, &file.name),
                ),
                (header::ACCEPT_RANGES, "bytes".to_string()),
                (header::CONTENT_LENGTH, total.to_string()),
                (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
                (
                    header::CONTENT_SECURITY_POLICY,
                    FILE_CONTENT_SECURITY_POLICY.to_string(),
                ),
                (header::X_FRAME_OPTIONS, "DENY".to_string()),
                (header::CACHE_CONTROL, cache_control.to_string()),
            ],
            file.bytes.clone(),
        )
            .into_response(),
    }
}

/// Checks if a private image is now shown by an active scheduled announcement
/// (`StatusPageAnnouncement.showAnnouncementAt <= now()`) and promotes it to
/// `isPublic = true` (`PublishedImages.publishWhenShown`).
async fn promote_due_scheduled_announcement_image(
    state: &CoreDomainState,
    file: &StoredFileRecord,
    token: &str,
) -> bool {
    let Some(pool) = state.store.pg_pool() else {
        return false;
    };
    let Some(pid) = file
        .project_id
        .as_deref()
        .and_then(|p| Uuid::parse_str(p.trim()).ok())
    else {
        return false;
    };
    let Ok(fid) = Uuid::parse_str(file.id.trim()) else {
        return false;
    };
    let pattern = format!("%/file/image/access-token/{token}%");
    let shown: bool = sqlx::query_scalar(
        r#"SELECT EXISTS (
               SELECT 1 FROM "StatusPageAnnouncement"
               WHERE "projectId" = $1
                 AND "deletedAt" IS NULL
                 AND ("showAnnouncementAt" IS NULL OR "showAnnouncementAt" <= now())
                 AND "description" IS NOT NULL
                 AND "description" LIKE $2
           )"#,
    )
    .bind(pid)
    .bind(pattern)
    .fetch_one(pool)
    .await
    .unwrap_or(false);
    if shown {
        let _ = sqlx::query(
            r#"UPDATE "File" SET "isPublic" = true, "updatedAt" = now()
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(fid)
        .bind(pid)
        .execute(pool)
        .await;
    }
    shown
}

/// The signed-in person an image request comes from, read as Node's
/// `FileViewerAccess.getViewer` reads them: from their own session. An API
/// key, the master API key and an MCP client are nobody's browser, and open
/// no private image.
fn session_viewer(props: &InteractionProps) -> Option<&str> {
    if props.api_key_id.is_some()
        || props.api_key_name.is_some()
        || props.mcp_oauth_grant_id.is_some()
    {
        return None;
    }
    props.user_id.as_deref()
}

async fn get_image_by_token(
    State(state): State<Arc<CoreDomainState>>,
    Path(token): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let trimmed = token.trim();
    if trimmed.is_empty() {
        return Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()));
    }
    let Some(file) = state.store.get_file_by_access_token(trimmed).await? else {
        return Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()));
    };

    // Public only while marked public, as Node reads `isPublic: true` alone:
    // an icon is made public when the record showing it is saved; a scheduled
    // announcement whose show time has arrived promotes its image on first fetch.
    if file.is_public || promote_due_scheduled_announcement_image(&state, &file, trimmed).await {
        return Ok(build_file_response(&file, false, true, &headers));
    }

    if may_view_private_image(&state, &file, &headers, qp).await {
        Ok(build_file_response(&file, false, false, &headers))
    } else {
        Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()))
    }
}

/// Whether the person signed in may see a private image (Node's
/// `FileViewerAccess.keepReadableFile`): a master admin; for a file of no
/// project, its uploader; for a project's file, a member of that project as
/// they are now - its uploader, or a reader of a record showing it. Having
/// uploaded it opens nothing to somebody who has left the project. Who is
/// asking is read from their own session, whatever project the request
/// names, and what they hold from the file's own project.
async fn may_view_private_image(
    state: &CoreDomainState,
    file: &StoredFileRecord,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> bool {
    let Some(viewer) = session_in(state, headers, qp.clone(), None).await else {
        return false;
    };
    let Some(user_id) = session_viewer(&viewer) else {
        return false;
    };
    if viewer.is_master_admin {
        return true;
    }
    let is_uploader = file
        .uploader_user_id
        .as_deref()
        .is_some_and(|uploader| uploader.eq_ignore_ascii_case(user_id));
    let Some(project_id) = file.project_id.as_deref() else {
        return is_uploader;
    };
    let Some(in_project) = session_in(state, headers, qp, Some(project_id)).await else {
        return false;
    };
    if in_project.tenant_access(project_id).is_none() {
        return false;
    }
    if is_uploader {
        return true;
    }
    state
        .store
        .can_caller_view_shown_image(file, project_id, &in_project, state.config.billing_enabled)
        .await
        .unwrap_or(false)
}

/// The request's own session, read in `project` or in none - never in the
/// project the request names (Node's `FileViewerAccess.getViewer` and
/// `getProjectPermission`). `None` when it cannot be read there: no
/// session, the project gone or blocked, or its SSO still to sign in with.
async fn session_in(
    state: &CoreDomainState,
    headers: &HeaderMap,
    mut qp: HashMap<String, String>,
    project: Option<&str>,
) -> Option<InteractionProps> {
    let mut headers = headers.clone();
    headers.remove(HEADER_TENANT_ID);
    headers.remove(HEADER_PROJECT_ID);
    qp.remove("tenantid");
    let params = project
        .map(|project_id| HashMap::from([("projectId".to_string(), project_id.to_string())]))
        .unwrap_or_default();
    authenticate(state, &headers, params, qp, None).await.ok()
}

async fn get_public_image_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(image_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let Ok(uuid) = Uuid::parse_str(image_id.trim()) else {
        return Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()));
    };
    let Some(file) = state.store.get_file_by_id(&uuid.to_string()).await? else {
        return Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()));
    };
    // Public files only, never a private one by its id (an id is no secret);
    // public only while marked public, an icon included (Node's
    // `FileViewerAccess.findPublicFile`).
    if !file.is_public {
        return Err(DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string()));
    }
    Ok(build_file_response(&file, false, true, &headers))
}

async fn download_custom_field_file(
    State(state): State<Arc<CoreDomainState>>,
    Path((project_id_raw, record_kind, record_id_raw, file_id_raw)): Path<(
        String,
        String,
        String,
        String,
    )>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let not_found = || DomainError::NotFound(FILE_NOT_FOUND_MESSAGE.to_string());

    let kind_norm = record_kind.trim().to_ascii_lowercase();
    if !CUSTOM_FIELD_RECORD_KINDS.contains(&kind_norm.as_str()) {
        return Err(not_found());
    }
    let Ok(project_uuid) = Uuid::parse_str(project_id_raw.trim()) else {
        return Err(not_found());
    };
    let Ok(record_uuid) = Uuid::parse_str(record_id_raw.trim()) else {
        return Err(not_found());
    };
    let Ok(file_uuid) = Uuid::parse_str(file_id_raw.trim()) else {
        return Err(not_found());
    };
    let project_id = project_uuid.to_string();
    let record_id = record_uuid.to_string();
    let file_id = file_uuid.to_string();

    // Authenticate & verify caller has project + record + custom-field read access; mask ALL failures as 404!
    let Ok(props) = authenticate(
        &state,
        &headers,
        HashMap::from([("projectId".to_string(), project_id.clone())]),
        qp,
        None,
    )
    .await
    else {
        return Err(not_found());
    };
    if assert_reads_project_records(&props, &project_id).is_err() {
        return Err(not_found());
    }

    let Some(record) = state
        .store
        .get_custom_field_record_for_caller(
            &project_id,
            &kind_norm,
            &record_id,
            &props,
            state.config.billing_enabled,
        )
        .await?
    else {
        return Err(not_found());
    };
    if !record.custom_fields_readable {
        return Err(not_found());
    }
    if let Some(allowed_users) = &record.allowed_reader_user_ids {
        let allowed = props.is_root
            || props.is_master_admin
            || props
                .user_id
                .as_deref()
                .is_some_and(|uid| allowed_users.iter().any(|a| a.eq_ignore_ascii_case(uid)));
        if !allowed {
            return Err(not_found());
        }
    }

    // Verify file is currently held in a File/Multiple-files custom field on this record.
    if !record
        .held_file_ids
        .iter()
        .any(|fid| fid.eq_ignore_ascii_case(&file_id))
    {
        return Err(not_found());
    }

    // Verify FileOwnership: stored file must belong to this exact projectId.
    let Some(file) = state.store.get_file_by_id(&file_id).await? else {
        return Err(not_found());
    };
    if !file
        .project_id
        .as_deref()
        .is_some_and(|fp| fp.eq_ignore_ascii_case(&project_id))
    {
        return Err(not_found());
    }

    Ok(build_file_response(&file, true, false, &headers))
}
