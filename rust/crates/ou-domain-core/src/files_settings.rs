//! Wave 1 (`#13739`) — `FileAPI`, `CustomFieldFileAPI`, `GlobalConfigAPI`, `IPWhitelistAPI`,
//! `CustomFieldDefinitionAPI`, `NotificationAPI`, `DomainAPI`, `AcmeChallengeAPI`, and
//! `GitHubAPI`.

use crate::custom_domains::{
    self, CustomDomainDnsCheckResult, DnsRecordCheck, DnsRecordCheckOutcome, DnsRecordType,
};
use crate::github;
use crate::reauthentication;
use crate::sign_in_clearing;
use crate::state::{
    CoreDomainState, GitHubConnectStateRecord, GlobalConfigState, ServerAlertDestination,
    StoredFileRecord, UserRecord,
};
use crate::users::iso_millis;
use crate::{
    assert_authenticated_project_member, assert_credential_can_write, assert_credentials_present,
    assert_master_admin, assert_master_admin_or_master_api_key, assert_permitted_in_project,
    assert_reads_project_records, assert_tenant_scoped, authenticate, generate_random_secret_uuid,
    holds_any_of, holds_any_project_permission, is_project_member, master_api_key_hash,
    no_cache_json, no_store_json, parse_json_object, parse_uuid, secret_hint, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use chrono::Utc;
use ou_admin::server_setup_backups::{
    evaluate_backups, read_backup_schedule, read_backup_script_run, read_last_backup,
    read_restore_drills, restore_checks_json, with_restore_checks, BackupFacts, BackupsCheck,
    BackupsStatus, BACKUPS_FEATURE,
};
use ou_auth::HttpProtocol;
use ou_base_api::session_token::is_uuid_text;
use ou_base_api::HEADER_PROJECT_ID;
use ou_config::EnvSource;
use ou_db_pg::server_products::{
    parse_server_products_settings, parse_server_products_starting_value, preset_of,
    server_products_off, switchable_products, ProductKey, ServerProductsPreset,
    ServerProductsSettings, SERVER_PRODUCTS_ENV_VAR, TELEMETRY_INGESTION_PRODUCTS,
};
use ou_db_pg::table_permission::{
    check_model_permissions, check_table_level_permissions, ModelPermissions,
};
use ou_db_pg::{
    find_table, plan_required_message, DatabaseRequestType, InteractionProps, PlanType, UserType,
};
use ou_notifications::node_url::refused_value;
use ou_notifications::telephony_config::load_server_telephony_config_with_pool;
use ou_notifications::voice_sms::{
    build_call_and_sms_gateway_payload, AlternativeProviderConfig, AlternativeTelephonyDispatcher,
    CallAndSmsGatewayClient, CallAndSmsGatewayEvent, GatewayPayloadInput, TelephonyProviderKind,
};
use ou_notifications::webhook_address::mask_webhook_address;
use ou_notifications::workspace_app_health::{
    summarize, workspace_app_statuses, WorkspaceAppState, WorkspaceAppStatus,
};
use ou_wire::{deserialize_value, ObjectType, WireValue, HEADER_TENANT_ID};
use ou_workers::executors::server_alert_card::{
    destination_from_input, destination_problem, destination_server_problem, destination_to_stored,
    is_full, is_valid_uuid, problems,
};
use ou_workers::executors::server_alert_destinations::{read_destinations, DestinationKind};
use ou_workers::executors::server_alert_test::test_answer;
use ou_workers::executors::sign_in_settings_cleared::SignInSettingsClearedBy;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use uuid::Uuid;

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

// ============================================================================
// GlobalConfigAPI
// ============================================================================

/// Anybody's, signed in or not (Node's `GlobalConfigAPI.buildVarsResponse`):
/// the switches the pages follow, and whether the server can send email, or
/// SMS and calls. Never the version the server runs: Node tells it to master
/// admins alone, since it says which published security issues the server
/// still has. The crate keeps no record of failed sends, so a channel that
/// is set up counts as one that can send (Node also says no for one that has
/// failed ever since it was set up). Projects choose their call voice only
/// on a self-hosted server whose master admin let them
/// (`ProjectCallVoice.areOffered`).
async fn global_config_vars(
    State(state): State<Arc<CoreDomainState>>,
) -> Result<Json<Value>, DomainError> {
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "disableUserProjectCreation": cfg.disable_user_project_creation,
        "disablePushNotifications": cfg.disable_push_notifications,
        "canSendEmail": cfg.email_configured,
        "canSendSmsOrCall": cfg.twilio_configured,
        "canProjectsChooseCallVoice":
            !state.config.billing_enabled && cfg.let_projects_choose_call_voice,
    })))
}

/// Builds one channel status entry matching Node's `ServerChannelStatus`.
/// A stored entry's text, when it says something.
fn entry_text<'a>(entry: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    entry
        .and_then(|entry| entry.get(key))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

/// Since when a channel fails, and why (`ServerSendingStatusUtil.getFailure`): its sends
/// refused - or, while they go out, its credentials refused when they were last checked
/// (#12949), or the messages they sent not delivered (#12936), which the words tell apart. A
/// send refused says more, and is said first.
struct ChannelFailure<'a> {
    failing_since: Option<&'a str>,
    last_failure: Option<&'a str>,
    is_undelivered: bool,
    is_credentials_refused: bool,
}

fn channel_failure(entry: Option<&Map<String, Value>>) -> ChannelFailure<'_> {
    let failing_since = entry_text(entry, "failingSince");
    let delivery_failing_since = entry_text(entry, "deliveryFailingSince");
    let credentials_problem = entry_text(entry, "credentialsProblem");
    if failing_since.is_some()
        || (delivery_failing_since.is_none() && credentials_problem.is_none())
    {
        return ChannelFailure {
            failing_since,
            last_failure: entry_text(entry, "lastFailure"),
            is_undelivered: false,
            is_credentials_refused: false,
        };
    }
    if credentials_problem.is_some() {
        return ChannelFailure {
            failing_since: entry_text(entry, "credentialsFailingSince")
                .or_else(|| entry_text(entry, "credentialsCheckedAt")),
            last_failure: credentials_problem,
            is_undelivered: false,
            is_credentials_refused: true,
        };
    }
    ChannelFailure {
        failing_since: delivery_failing_since,
        last_failure: entry_text(entry, "lastDeliveryFailure"),
        is_undelivered: true,
        is_credentials_refused: false,
    }
}

/// Whether a channel fails (`ServerSendingStatusUtil.getState`): its sends fail, the messages
/// it sent are not delivered, or the provider refused its credentials when they were last
/// checked.
fn is_channel_failing(entry: Option<&Map<String, Value>>) -> bool {
    ["failingSince", "deliveryFailingSince", "credentialsProblem"]
        .into_iter()
        .any(|key| entry_text(entry, key).is_some())
}

/// Where one of the server's channels stands, as a master admin reads it
/// (`ServerSendingStatusUtil.getStatus`).
fn build_server_channel_status(
    channel: &str,
    configured: bool,
    set_up_problem: Option<&str>,
    health: Option<&Value>,
) -> Value {
    let entry = health
        .and_then(|h| h.get(channel))
        .and_then(Value::as_object);
    let last_worked_at =
        entry_text(entry, "lastWorkedAt").or_else(|| entry_text(entry, "lastSucceededAt"));
    let failure = channel_failure(entry);
    let is_set_up = configured && set_up_problem.is_none();
    let (state, problem) = if !is_set_up {
        (
            "not-set-up",
            set_up_problem.or(match channel {
                "email" => Some("Nothing is set up for email."),
                "sms" => Some("Nothing is set up for SMS."),
                "call" => Some("Nothing is set up for phone calls."),
                "push" => Some("Push notifications are turned off on this server."),
                _ => Some("Not set up."),
            }),
        )
    } else if is_channel_failing(entry) {
        ("failing", None)
    } else if last_worked_at.is_some() {
        ("working", None)
    } else {
        ("untested", None)
    };
    let is_failing = state == "failing";
    let mut status = Map::new();
    status.insert("channel".to_string(), json!(channel));
    status.insert("state".to_string(), json!(state));
    status.insert("hasWorked".to_string(), json!(last_worked_at.is_some()));
    status.insert("lastWorkedAt".to_string(), json!(last_worked_at));
    status.insert(
        "failingSince".to_string(),
        json!(failure.failing_since.filter(|_| is_failing)),
    );
    status.insert(
        "lastFailure".to_string(),
        json!(failure.last_failure.filter(|_| is_failing)),
    );
    status.insert("setUpProblem".to_string(), json!(problem));
    if is_failing && failure.is_undelivered {
        status.insert("isUndelivered".to_string(), json!(true));
    }
    // When the credentials were last checked, and what was found (#12949).
    if let (true, Some(checked_at)) = (is_set_up, entry_text(entry, "credentialsCheckedAt")) {
        status.insert("credentialsCheckedAt".to_string(), json!(checked_at));
        if let (Some(unchecked), None) = (
            entry_text(entry, "credentialsUnchecked"),
            entry_text(entry, "credentialsProblem"),
        ) {
            status.insert("credentialsUnchecked".to_string(), json!(unchecked));
        }
    }
    if is_failing && failure.is_credentials_refused {
        status.insert("isCredentialsRefused".to_string(), json!(true));
    }
    Value::Object(status)
}

/// Where the server's email, SMS, calls and push stand
/// (`ServerSendingStatus.getStatusesFrom`), as Settings > Emails and the server
/// setup checklist both read them.
struct ServerChannelStatuses {
    email: Value,
    sms: Value,
    call: Value,
    push: Value,
}

/// Each of the server's own channels. Whether one is set up follows its
/// set-up problem alone, as Node's `ServerSendingStatus.getStatusFrom` decided
/// it: `email_configured` and `twilio_configured` say whether the server can
/// send, which a channel set up but refused before it ever sent cannot. That
/// channel is failing, in the provider's words, never "not set up".
fn server_channel_statuses(cfg: &GlobalConfigState) -> ServerChannelStatuses {
    let health = cfg.server_sending_health.as_ref();
    ServerChannelStatuses {
        email: build_server_channel_status(
            "email",
            true,
            cfg.email_set_up_problem.as_deref(),
            health,
        ),
        sms: build_server_channel_status("sms", true, cfg.sms_set_up_problem.as_deref(), health),
        call: build_server_channel_status("call", true, cfg.call_set_up_problem.as_deref(), health),
        push: build_server_channel_status(
            "push",
            !cfg.disable_push_notifications,
            cfg.disable_push_notifications
                .then_some("Push notifications are turned off on this server."),
            health,
        ),
    }
}

async fn global_config_sending_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let ServerChannelStatuses {
        email,
        sms,
        call,
        push,
    } = server_channel_statuses(&cfg);
    // What OneUptime Health found in the Workers' latest check, counted from
    // the answer they keep (#12790, `readInstallationHealthCounts`): the
    // banner on a master admin's pages, the count beside OneUptime Health,
    // and where /admin lands. None when no check of the last 15 minutes is kept.
    let health = match state.cache.as_deref() {
        Some(cache) => {
            let now =
                chrono::DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
            ou_admin::stored_answer::read_health_finding_counts(cache, now).await
        }
        None => None,
    };
    Ok(Json(json!({
        "channels": [email, sms, call, push],
        "globalProbes": Value::Null,
        "health": health,
        "emailConfigured": cfg.email_configured,
        "twilioConfigured": cfg.twilio_configured,
    })))
}

async fn global_config_messaging_channel_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let health = cfg.server_sending_health.as_ref();
    // `ServerSendingStatus.getExtendedChannelStatusFrom`, as the route answers it.
    let extended = [
        ("whatsapp", cfg.whatsapp_set_up),
        ("telegram", cfg.telegram_set_up),
    ]
    .into_iter()
    .map(|(ch, is_set_up)| {
        let entry = health.and_then(|h| h.get(ch)).and_then(Value::as_object);
        let last_worked =
            entry_text(entry, "lastSucceededAt").or_else(|| entry_text(entry, "lastWorkedAt"));
        let failure = channel_failure(entry);
        let state_str = if !is_set_up {
            "not-set-up"
        } else if is_channel_failing(entry) {
            "failing"
        } else if last_worked.is_some() {
            "working"
        } else {
            "untested"
        };
        json!({
            "channel": ch,
            "state": state_str,
            "lastWorkedAt": last_worked,
            "failingSince": failure.failing_since,
            "lastFailure": failure.last_failure,
            // The last check of its credentials (#12949).
            "credentialsCheckedAt": entry_text(entry, "credentialsCheckedAt").filter(|_| is_set_up),
            "credentialsUnchecked": entry_text(entry, "credentialsUnchecked")
                .filter(|_| is_set_up && entry_text(entry, "credentialsProblem").is_none()),
            "isCredentialsRefused": state_str == "failing" && failure.is_credentials_refused,
        })
    })
    .collect::<Vec<_>>();
    Ok(no_cache_json(json!({
        "channels": extended,
        "email": cfg.email_configured,
        "sms": cfg.twilio_configured,
        "call": cfg.twilio_configured,
    })))
}

const SERVER_EMAIL_LOG_PAGE_SIZE: u32 = 25;
const MAX_SERVER_EMAIL_LOG_SKIP: u32 = 100_000;

async fn global_config_email_log(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_master_admin(&props)?;
    let failed_only = qp.get("failedOnly").is_some_and(|v| v == "true");
    let skip = qp
        .get("skip")
        .and_then(|v| v.parse::<u32>().ok())
        .map(|n| n.min(MAX_SERVER_EMAIL_LOG_SKIP))
        .unwrap_or(0);
    let (entries, has_more) = state
        .store
        .list_server_email_logs(failed_only, skip, SERVER_EMAIL_LOG_PAGE_SIZE)
        .await?;
    let retention_in_days = if state.config.billing_enabled { 3 } else { 30 };
    Ok(no_cache_json(json!({
        "entries": entries,
        "hasMore": has_more,
        "retentionInDays": retention_in_days,
    })))
}

async fn global_config_sessions_without_sso(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let users = state.store.list_users().await?;
    // Node's `UserSessionService.countPeopleSignedInWithoutSso`: distinct people
    // with at least one non-SSO session, master admins left out.
    let people_count = users
        .iter()
        .filter(|u| !u.is_master_admin && u.sessions_without_sso > 0)
        .count();
    Ok(no_cache_json(json!({ "peopleCount": people_count })))
}

async fn global_config_end_sessions_without_sso(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Refused until the server requires SSO: they would sign in again with
    // their password at once.
    if !state.store.get_global_config().await?.require_sso_for_login {
        return Err(DomainError::BadData(
            SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let users = state.store.list_users().await?;
    let mut ended = 0u32;
    for mut u in users {
        if u.sessions_without_sso > 0 && !u.is_master_admin {
            ended = ended.saturating_add(u.sessions_without_sso);
            u.sessions_without_sso = 0;
            state.store.upsert_user(u).await?;
        }
    }
    Ok(Json(json!({ "sessionsEnded": ended })))
}

async fn global_config_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let users = state.store.list_users().await?;
    let people_count = users
        .iter()
        .filter(|u| !u.is_master_admin && sign_in_clearing::has_anything_saved(u))
        .count();
    Ok(no_cache_json(json!({ "peopleCount": people_count })))
}

async fn global_config_clear_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Refused until the server requires SSO: what they saved still signs
    // them in.
    if !state.store.get_global_config().await?.require_sso_for_login {
        return Err(DomainError::BadData(
            CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let mut covered: Vec<String> = state
        .store
        .list_users()
        .await?
        .into_iter()
        .filter(|user| !user.is_master_admin && sign_in_clearing::has_anything_saved(user))
        .map(|user| user.id)
        .collect();
    covered.sort();
    let clearer = sign_in_clearing::Clearer {
        user_id: props.user_id.clone().unwrap_or_default(),
        by: SignInSettingsClearedBy::ServerAdmin,
    };
    let people_cleared = sign_in_clearing::clear_people(&state, &covered, &clearer).await?;
    Ok(Json(json!({ "peopleCleared": people_cleared })))
}

/// Allowed admin choice per setup checklist check ID (`SERVER_SETUP_CHECKS`).
fn allowed_setup_choice(check_id: &str) -> Option<Option<&'static str>> {
    match check_id {
        "email"
        | "https"
        | "master-admin-two-factor"
        | "outage-notifications"
        | "global-runners"
        | "browser-push"
        | "slack-and-microsoft-teams"
        | "ai-provider"
        | "single-sign-on" => Some(None),
        "signups" | "sms-and-calls" | "probes" | "update-checks" => Some(Some("skipped")),
        "backups" => Some(Some("confirmed")),
        _ => None,
    }
}

/// A check's status from where one of the server's channels stands
/// (`ServerSetupChecklistUtil.channelStatus`).
fn channel_check_status(channel: &Value) -> &'static str {
    match channel["state"].as_str() {
        Some("not-set-up") => "not-set-up",
        Some("untested") => "untested",
        Some("failing") => "failing",
        _ => "done",
    }
}

/// The time a failing channel's check says (`getFailingTime`): since when it
/// fails - or, while it fails because its credentials were refused, when they
/// were checked (#12949).
fn failing_time(channel: &Value) -> Value {
    match channel
        .get("credentialsCheckedAt")
        .filter(|at| at.is_string())
    {
        Some(checked_at) if channel["isCredentialsRefused"] == json!(true) => checked_at.clone(),
        _ => channel["failingSince"].clone(),
    }
}

/// A channel's status with what takes it, as a check's `channels` hold it.
fn with_sent_through(channel: &Value, sent_through: Option<&str>) -> Value {
    let mut channel = channel.clone();
    if let Some(entry) = channel.as_object_mut() {
        entry.insert("sentThrough".to_string(), json!(sent_through));
    }
    channel
}

/// What a channel check says beside its status (`ServerSetupChecklistUtil.result`).
#[derive(Default)]
struct ChannelCheck {
    time: Value,
    sent_through: Option<String>,
    reason: Option<String>,
    is_undelivered: bool,
    is_credentials_refused: bool,
    channels: Vec<Value>,
    tests: Vec<&'static str>,
    /// False when the check's choice would change nothing now: SMS and calls
    /// once one of them is set up.
    is_choice_applicable: bool,
}

/// The email check (`evaluateEmail`): where the server's email stands, with
/// since when it fails or when it last worked, what takes it, and why it fails
/// or what its settings miss.
fn email_check(email: &Value, sent_through: Option<&str>) -> (&'static str, ChannelCheck) {
    let status = channel_check_status(email);
    let text = |key: &str| email[key].as_str().map(str::to_string);
    let check = ChannelCheck {
        time: if status == "failing" {
            failing_time(email)
        } else {
            email["lastWorkedAt"].clone()
        },
        sent_through: sent_through.map(str::to_string),
        reason: match status {
            "failing" => text("lastFailure"),
            "not-set-up" => text("setUpProblem"),
            _ => None,
        },
        is_undelivered: false,
        is_credentials_refused: email["isCredentialsRefused"] == json!(true),
        channels: vec![with_sent_through(email, sent_through)],
        tests: if status == "not-set-up" {
            Vec::new()
        } else {
            vec!["email"]
        },
        is_choice_applicable: true,
    };
    (status, check)
}

/// SMS and calls, as one check (`evaluateSmsAndCalls`): each that is set up
/// has to have worked since its settings were saved. Failing wins, then
/// untested. Nothing set up is open - unless an admin chose to do without
/// them, which applies only while nothing is.
fn sms_and_calls_check(
    sms: &Value,
    call: &Value,
    sent_through: (&str, &str),
    is_skipped: bool,
) -> (&'static str, ChannelCheck) {
    let channels = vec![
        with_sent_through(sms, Some(sent_through.0)),
        with_sent_through(call, Some(sent_through.1)),
    ];
    let set_up: Vec<&Value> = channels
        .iter()
        .filter(|channel| channel["state"] != json!("not-set-up"))
        .collect();
    let tests: Vec<&'static str> = set_up
        .iter()
        .map(|channel| {
            if channel["channel"] == json!("sms") {
                "sms"
            } else {
                "call"
            }
        })
        .collect();
    if set_up.is_empty() {
        let status = if is_skipped { "skipped" } else { "not-set-up" };
        return (
            status,
            ChannelCheck {
                channels,
                is_choice_applicable: true,
                ..ChannelCheck::default()
            },
        );
    }
    if let Some(first) = set_up
        .iter()
        .find(|channel| channel["state"] == json!("failing"))
    {
        let check = ChannelCheck {
            time: failing_time(first),
            sent_through: first["sentThrough"].as_str().map(str::to_string),
            reason: first["lastFailure"].as_str().map(str::to_string),
            is_undelivered: first["isUndelivered"] == json!(true),
            is_credentials_refused: first["isCredentialsRefused"] == json!(true),
            channels: channels.clone(),
            tests,
            is_choice_applicable: false,
        };
        return ("failing", check);
    }
    let is_untested = set_up
        .iter()
        .any(|channel| channel["state"] == json!("untested"));
    (
        if is_untested { "untested" } else { "done" },
        ChannelCheck {
            channels: channels.clone(),
            tests,
            is_choice_applicable: false,
            ..ChannelCheck::default()
        },
    )
}

/// The Slack and Microsoft Teams check (`evaluateWorkspaceApps`): not set
/// up while neither app is; failing while either is refused, or set up in
/// part, since the first failure began; done once each that is set up has
/// worked with the settings it runs with, and not checked yet until then.
/// Optional: it never brings the Dashboard's card back.
fn workspace_apps_check(apps: &[WorkspaceAppStatus]) -> (&'static str, ChannelCheck) {
    let summary = summarize(apps);
    let status = match summary.state {
        WorkspaceAppState::NotSetUp => "not-set-up",
        WorkspaceAppState::Untested => "untested",
        WorkspaceAppState::Failing => "failing",
        WorkspaceAppState::Working => "done",
    };
    (
        status,
        ChannelCheck {
            time: summary.time.map_or(Value::Null, Value::String),
            is_choice_applicable: true,
            ..ChannelCheck::default()
        },
    )
}

/// Builds Node's `ServerSetupChecklistAnswer` (`{ checks, openRequired, isHiddenForReader }`)
/// from the current `GlobalConfigState`, `CoreDomainConfig`, and reader user ID.
async fn build_setup_checklist_answer(
    state: &CoreDomainState,
    reader_user_id: Option<&str>,
) -> Result<Value, DomainError> {
    let cfg = state.store.get_global_config().await?;
    let raw_choices = cfg
        .server_setup_choices_raw
        .as_ref()
        .and_then(Value::as_object);
    let choice_entry = |id: &str| -> Option<Value> {
        if let Some(entry) = raw_choices
            .and_then(|o| o.get("choices"))
            .and_then(Value::as_object)
            .and_then(|m| m.get(id))
            .and_then(Value::as_object)
        {
            if let Some(kind) = entry.get("kind").and_then(Value::as_str) {
                return Some(json!({
                    "kind": kind,
                    "at": entry.get("at").and_then(Value::as_str).unwrap_or("2026-01-01T00:00:00.000Z"),
                    "byUserId": entry.get("byUserId").and_then(Value::as_str),
                }));
            }
        }
        cfg.setup_checklist_choices.get(id).map(|kind| {
            json!({
                "kind": kind,
                "at": iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string()),
                "byUserId": Value::Null,
            })
        })
    };

    let make_check = |id: &str,
                      tier: &str,
                      is_done: bool,
                      status_override: Option<&str>,
                      reason: Option<&str>,
                      tests: Vec<&str>|
     -> (Value, bool) {
        let allowed = allowed_setup_choice(id).flatten();
        let choice = choice_entry(id);
        let choice_kind = choice
            .as_ref()
            .and_then(|c| c.get("kind"))
            .and_then(Value::as_str);
        let status = if let Some(ov) = status_override {
            ov
        } else if is_done {
            "done"
        } else {
            choice_kind.unwrap_or("not-set-up")
        };
        let is_finished = matches!(status, "done" | "skipped" | "confirmed");
        let row = json!({
            "id": id,
            "tier": tier,
            "status": status,
            "isFinished": is_finished,
            "time": Value::Null,
            "sentThrough": Value::Null,
            "reason": if is_done { None } else { reason },
            "channels": [],
            "choice": choice,
            "canChoose": if is_done { None } else { allowed },
            "tests": tests,
        });
        (row, is_finished)
    };

    // Email, and SMS and calls, as their channels stand (`evaluateEmail`,
    // `evaluateSmsAndCalls`): what Settings > Emails says of them.
    let statuses = server_channel_statuses(&cfg);
    let (email_status, email_row) = email_check(&statuses.email, cfg.email_sent_through.as_deref());
    let is_sms_skipped = choice_entry("sms-and-calls")
        .as_ref()
        .and_then(|choice| choice.get("kind"))
        .and_then(Value::as_str)
        == Some("skipped");
    let (sms_status, sms_row) = sms_and_calls_check(
        &statuses.sms,
        &statuses.call,
        (
            cfg.sms_sent_through.as_deref().unwrap_or("Twilio"),
            cfg.call_sent_through.as_deref().unwrap_or("Twilio"),
        ),
        is_sms_skipped,
    );
    // The Slack and Microsoft Teams apps the server runs with, each where it
    // stands (`evaluateWorkspaceApps`, #12944).
    let workspace_apps = workspace_app_statuses(
        &state.config.slack_app,
        &state.config.microsoft_teams_app,
        cfg.slack_app_health.as_ref(),
        cfg.microsoft_teams_app_health.as_ref(),
    );
    let (apps_status, apps_row) = workspace_apps_check(&workspace_apps);
    let mut channel_checks = HashMap::from([
        ("email", (email_status, email_row)),
        ("sms-and-calls", (sms_status, sms_row)),
        ("slack-and-microsoft-teams", (apps_status, apps_row)),
    ]);
    // A channel check as Node's `ServerSetupChecklistUtil.result` makes one: a
    // choice is shown only while the check stands on it, and offered while the
    // check is open and the choice would count, or to undo it.
    let channel_row = |id: &str, tier: &str, status: &str, check: ChannelCheck| -> (Value, bool) {
        let is_finished = matches!(status, "done" | "skipped" | "confirmed");
        let choice = choice_entry(id).filter(|_| matches!(status, "skipped" | "confirmed"));
        let can_choose = if choice.is_some() || (!is_finished && check.is_choice_applicable) {
            allowed_setup_choice(id).flatten()
        } else {
            None
        };
        let mut row = json!({
            "id": id,
            "tier": tier,
            "status": status,
            "isFinished": is_finished,
            "time": check.time,
            "sentThrough": check.sent_through,
            "reason": check.reason,
            "channels": check.channels,
            "choice": choice,
            "canChoose": can_choose,
            "tests": check.tests,
        });
        if let Some(row) = row.as_object_mut() {
            if check.is_undelivered && status == "failing" {
                row.insert("isUndelivered".to_string(), json!(true));
            }
            if check.is_credentials_refused && status == "failing" {
                row.insert("isCredentialsRefused".to_string(), json!(true));
            }
        }
        (row, is_finished)
    };

    // Backups (`evaluateBackups`), with what restoring them proved
    // (`withRestoreChecks`); a fact that could not be read is said so.
    let mut unreadable: Vec<&'static str> = Vec::new();
    let backups_check_row = {
        let confirmed_at = choice_entry("backups")
            .filter(|choice| choice.get("kind").and_then(Value::as_str) == Some("confirmed"))
            .and_then(|choice| {
                choice
                    .get("at")
                    .and_then(Value::as_str)
                    .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
                    .map(|at| at.with_timezone(&Utc))
            });
        let facts = backup_facts_of(state, &cfg, confirmed_at, &mut unreadable).await;
        // The clock the confirmation is dated by.
        let now = chrono::DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
        let check = with_restore_checks(evaluate_backups(&facts, now), &facts, now);
        backups_row(&check, &facts, &state.config, choice_entry("backups"))
    };
    let https_done = state.config.http_protocol == HttpProtocol::Https;
    let signups_done = cfg.disable_signup;
    let outage_done = !cfg.server_alert_destinations.is_empty();
    let push_done = !cfg.disable_push_notifications;

    let mut checks = Vec::new();
    let mut open_required = Vec::new();

    for (id, tier, done, status_ov, reason, tests) in [
        ("email", "required", false, None, None, vec![]),
        (
            "https",
            "required",
            https_done,
            None,
            if https_done {
                None
            } else {
                Some("HTTP_PROTOCOL is not set to https.")
            },
            vec![],
        ),
        ("signups", "required", signups_done, None, None, vec![]),
        ("sms-and-calls", "recommended", false, None, None, vec![]),
        ("probes", "recommended", false, None, None, vec![]),
        ("backups", "recommended", false, None, None, vec![]),
        ("update-checks", "recommended", false, None, None, vec![]),
        (
            "outage-notifications",
            "recommended",
            outage_done,
            None,
            None,
            vec![],
        ),
        ("browser-push", "optional", push_done, None, None, vec![]),
        (
            "slack-and-microsoft-teams",
            "optional",
            false,
            None,
            None,
            vec![],
        ),
        ("ai-provider", "optional", false, None, None, vec![]),
        (
            "single-sign-on",
            "optional",
            cfg.require_sso_for_login,
            None,
            None,
            vec![],
        ),
    ] {
        let (mut row, is_finished) = match channel_checks.remove(id) {
            Some((status, check)) => channel_row(id, tier, status, check),
            None if id == "backups" => backups_check_row.clone(),
            None => make_check(id, tier, done, status_ov, reason, tests),
        };
        // Each app, where it stands and why it fails: what the row says under
        // it, and OneUptime Health's findings.
        if id == "slack-and-microsoft-teams" {
            if let Some(row) = row.as_object_mut() {
                row.insert(
                    "workspaceApps".to_string(),
                    Value::Array(
                        workspace_apps
                            .iter()
                            .map(WorkspaceAppStatus::to_json)
                            .collect(),
                    ),
                );
            }
        }
        if tier == "required" && !is_finished {
            open_required.push(id.to_string());
        }
        checks.push(row);
    }

    let is_hidden_for_reader = match reader_user_id {
        Some(uid) => {
            raw_choices
                .and_then(|o| o.get("hiddenBy"))
                .and_then(Value::as_object)
                .and_then(|m| m.get(uid))
                .and_then(Value::as_object)
                .and_then(|entry| entry.get("openRequired"))
                .and_then(Value::as_array)
                .is_some_and(|saved| {
                    open_required
                        .iter()
                        .all(|req_id| saved.iter().any(|v| v.as_str() == Some(req_id.as_str())))
                })
                || cfg.setup_checklist_hidden
        }
        None => false,
    };

    let mut answer = json!({
        "checks": checks,
        "openRequired": open_required,
        "isHiddenForReader": is_hidden_for_reader,
    });
    // The facts that could not be read, taken as not set up (#12759).
    if let (false, Some(answer)) = (unreadable.is_empty(), answer.as_object_mut()) {
        answer.insert("unreadable".to_string(), json!(unreadable));
    }
    Ok(answer)
}

/// What the Backups step reads (`ServerSetupChecklist.readFacts`): the last
/// run `npm run backup`, or a Kubernetes install's own backups, told the
/// server of; the last backup the server made, its schedule and its restore
/// drills, where it keeps them; and a master admin's confirmation. What
/// could not be read is added to `unreadable` in Node's words, and taken as
/// none.
async fn backup_facts_of(
    state: &CoreDomainState,
    cfg: &GlobalConfigState,
    confirmed_at: Option<chrono::DateTime<Utc>>,
    unreadable: &mut Vec<&'static str>,
) -> BackupFacts {
    let is_enterprise = state.enterprise_features.is_enterprise_edition();
    let is_licensed = state.enterprise_features.is_feature_active(BACKUPS_FEATURE);
    let mut facts = BackupFacts {
        last_script_backup: read_backup_script_run(cfg.backup_script_last_run.as_ref()),
        has_scheduled_backups: is_enterprise,
        confirmed_at,
        ..BackupFacts::default()
    };
    let Some(pool) = state.store.pg_pool() else {
        return facts;
    };
    let (last_backup, schedule, restore_drills) = tokio::join!(
        read_last_backup(pool),
        read_backup_schedule(pool, is_enterprise, is_licensed),
        read_restore_drills(pool, is_enterprise, is_licensed),
    );
    facts.last_backup = read_or_none(last_backup, "the last backup", unreadable);
    facts.schedule = read_or_none(schedule, "the backup schedule", unreadable);
    facts.restore_drills = read_or_none(restore_drills, "the restore drills", unreadable);
    facts
}

/// A fact the checklist read, or none when it could not be read, which
/// `unreadable` then names (`ServerSetupChecklist.orDefault`, #12759).
fn read_or_none<T>(
    read: Result<Option<T>, sqlx::Error>,
    what: &'static str,
    unreadable: &mut Vec<&'static str>,
) -> Option<T> {
    read.unwrap_or_else(|err| {
        tracing::warn!(error = %err, "Server setup checklist could not read {what}.");
        unreadable.push(what);
        None
    })
}

/// The Backups step as the checklist answers it (`result` with
/// `withBackupFacts`): its status, when, why it fails, the choice to confirm
/// the server is backed up while it would count, and what the Admin
/// Dashboard's lines under it read.
fn backups_row(
    check: &BackupsCheck,
    facts: &BackupFacts,
    config: &crate::state::CoreDomainConfig,
    choice: Option<Value>,
) -> (Value, bool) {
    let status = check.status.as_str();
    let is_finished = check.is_finished();
    // A choice is shown only while the step stands on it, and offered while
    // the step is open and the choice would count, or to undo it.
    let choice = choice.filter(|_| check.status == BackupsStatus::Confirmed);
    let can_choose =
        (choice.is_some() || (!is_finished && check.is_choice_applicable)).then_some("confirmed");
    let mut row = json!({
        "id": "backups",
        "tier": "recommended",
        "status": status,
        "isFinished": is_finished,
        "time": check.time.map(|at| at.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
        "sentThrough": Value::Null,
        "reason": check.reason.map(str::to_string).or_else(|| check.error.clone()),
        "channels": [],
        "choice": choice,
        "canChoose": can_choose,
        "tests": [],
        "hasScheduledBackups": facts.has_scheduled_backups,
        "installKind": ou_admin::health_catalogue::install_kind_name(config.install_kind),
    });
    if let Some(row) = row.as_object_mut() {
        if let Some(made_by) = check.made_by {
            row.insert("backupMadeBy".to_string(), json!(made_by.as_str()));
        }
        if check.is_refused_for_room {
            row.insert("backupRefused".to_string(), json!("no-room"));
        }
        if let Some(offsite) = check.offsite {
            row.insert("backupOffsite".to_string(), json!(offsite.as_str()));
        }
        if let Some(stop) = check.schedule_stop {
            row.insert("backupScheduleStop".to_string(), json!(stop.as_str()));
        }
        if let Some(next) = check.next_backup_at {
            row.insert(
                "nextBackupAt".to_string(),
                json!(next.to_rfc3339_opts(chrono::SecondsFormat::Millis, true)),
            );
        }
        if let Some(said) = check.restore_checks.as_ref().and_then(restore_checks_json) {
            row.insert("restoreChecks".to_string(), said);
        }
        if check.is_restore_unproven {
            row.insert("isRestoreUnproven".to_string(), json!(true));
        }
    }
    (row, is_finished)
}

async fn global_config_setup_checklist(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin_or_master_api_key(&props)?;
    let answer = build_setup_checklist_answer(&state, props.user_id.as_deref()).await?;
    Ok(Json(answer))
}

async fn global_config_setup_checklist_choice(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let check = payload
        .get("check")
        .or_else(|| payload.get("step"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Unknown setup checklist check.".to_string()))?;
    let allowed = allowed_setup_choice(check)
        .ok_or_else(|| DomainError::BadData("Unknown setup checklist check.".to_string()))?;
    let choice_val = payload.get("choice");
    let new_choice: Option<&str> = match choice_val {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if allowed != Some(s.as_str()) {
                return Err(DomainError::BadData(
                    "This choice cannot be made for this check.".to_string(),
                ));
            }
            Some(s.as_str())
        }
        _ => {
            return Err(DomainError::BadData(
                "This choice cannot be made for this check.".to_string(),
            ));
        }
    };

    let mut cfg = state.store.get_global_config().await?;
    let mut raw = cfg
        .server_setup_choices_raw
        .take()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut choices_obj = raw
        .get("choices")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    match new_choice {
        Some(kind) => {
            cfg.setup_checklist_choices
                .insert(check.to_string(), kind.to_string());
            let at = iso_millis(state.now_ms())
                .unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());
            choices_obj.insert(
                check.to_string(),
                json!({
                    "kind": kind,
                    "at": at,
                    "byUserId": props.user_id,
                }),
            );
        }
        None => {
            cfg.setup_checklist_choices.remove(check);
            choices_obj.remove(check);
        }
    }
    raw.insert("choices".to_string(), Value::Object(choices_obj));
    if !raw.contains_key("hiddenBy") {
        raw.insert("hiddenBy".to_string(), json!({}));
    }
    cfg.server_setup_choices_raw = Some(Value::Object(raw));
    state.store.set_global_config(cfg).await?;
    let answer = build_setup_checklist_answer(&state, props.user_id.as_deref()).await?;
    Ok(Json(answer))
}

async fn global_config_setup_checklist_hide(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let user_id = props
        .user_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Sign in to hide the setup checklist.".to_string()))?;
    let hidden = payload
        .get("hidden")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let current = build_setup_checklist_answer(&state, Some(&user_id)).await?;
    let open_required = current
        .get("openRequired")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let mut cfg = state.store.get_global_config().await?;
    let mut raw = cfg
        .server_setup_choices_raw
        .take()
        .and_then(|v| v.as_object().cloned())
        .unwrap_or_default();
    let mut hidden_by = raw
        .get("hiddenBy")
        .and_then(Value::as_object)
        .cloned()
        .unwrap_or_default();
    if hidden {
        let at =
            iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());
        hidden_by.insert(
            user_id.clone(),
            json!({
                "at": at,
                "openRequired": open_required,
            }),
        );
    } else {
        hidden_by.remove(&user_id);
    }
    cfg.setup_checklist_hidden = hidden;
    if !raw.contains_key("choices") {
        raw.insert("choices".to_string(), json!({}));
    }
    raw.insert("hiddenBy".to_string(), Value::Object(hidden_by));
    cfg.server_setup_choices_raw = Some(Value::Object(raw));
    state.store.set_global_config(cfg).await?;
    let answer = build_setup_checklist_answer(&state, Some(&user_id)).await?;
    Ok(Json(answer))
}

async fn global_config_retention_projects_reached(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_master_admin(&props)?;
    let kind = qp.get("kind").map(String::as_str);
    let max_days = qp
        .get("maximumInDays")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|d| *d > 0);
    let projects = state.store.list_projects().await?;
    if let (Some(kind @ ("Incident" | "Alert")), Some(maximum_in_days)) = (kind, max_days) {
        let count = projects
            .iter()
            .filter(|p| {
                let days = if kind == "Incident" {
                    p.retention.incident_days
                } else {
                    p.retention.alert_days
                };
                days == 0 || days > maximum_in_days
            })
            .count();
        return Ok(no_cache_json(json!({ "count": count })));
    }
    if qp.contains_key("kind") || qp.contains_key("maximumInDays") {
        return Err(DomainError::BadData(
            "Say which maximum to count projects for: the kind (Incident or Alert) and a maximum in days, one of the retention choices.".to_string(),
        ));
    }
    let reached = projects
        .iter()
        .filter(|p| p.retention.eligible_incidents > 0 || p.retention.eligible_alerts > 0)
        .count();
    Ok(no_cache_json(json!({
        "count": reached,
        "projectsReached": reached,
        "totalProjects": projects.len(),
    })))
}

async fn global_config_twilio_environment(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({ "configured": cfg.twilio_configured })))
}

async fn global_config_email_environment(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({ "configured": cfg.email_configured })))
}

/// Whether this server should be upgraded is for master admins only, as
/// Node's; this server does not check for updates yet, and says so rather
/// than that it is up to date.
/// `GET /global-config/update-status` (Node's `GlobalConfigAPI`): whether,
/// and why, this installation should be upgraded, from what the daily update
/// check (`InstanceUpdate:CheckForNewVersion`) stored - master admins only.
/// The Admin Dashboard's footer, its "Check for updates" button and its
/// security advisories page read it. On OneUptime Cloud (billing on), which
/// is not told to upgrade itself, it reports no update.
async fn global_config_update_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let is_self_hosted = !state.config.billing_enabled;
    let stored = if is_self_hosted {
        state.store.get_stored_update_check().await?
    } else {
        None
    };
    let status = ou_workers::update_check::build_update_status(
        &ou_workers::update_check::UpdateStatusInput {
            current_version: &state.config.server_version,
            is_update_check_disabled: state.config.update_check_disabled,
            is_self_hosted,
            channel: ou_workers::update_check::ReleaseChannel::followed(
                state.config.update_channel,
                is_self_hosted,
            ),
            stored: stored.as_ref(),
        },
    );
    Ok(Json(status.to_json()))
}

async fn global_config_test_call_sms_gateway(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    // If `to` is supplied, require a non-blank string; `Check Gateway` in Admin Dashboard sends `{}`.
    let to: Option<String> = match payload.get("to") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(_) => {
            return Err(DomainError::BadData(
                "Destination phone number 'to' is required.".to_string(),
            ));
        }
    };

    let explicit_provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_url = payload
        .get("url")
        .or_else(|| payload.get("baseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_secret = payload
        .get("secret")
        .or_else(|| payload.get("apiKey"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let server_cfg = if let Some(pool) = state.store.pg_pool() {
        Some(
            load_server_telephony_config_with_pool(pool, &|k| std::env::var(k).ok(), |raw| {
                raw.and_then(|s| state.config.read_stored_value(&s))
            })
            .await,
        )
    } else {
        None
    };

    let is_sip_requested = explicit_provider.is_some_and(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "sipvoicegateway" | "sip-voice-gateway" | "sip_voice_gateway" | "sip"
        )
    });
    let saved_sip_cfg = server_cfg
        .as_ref()
        .and_then(|c| c.call_alt_provider.as_ref())
        .filter(|c| c.kind == TelephonyProviderKind::SipVoiceGateway);

    if is_sip_requested || (explicit_url.is_none() && saved_sip_cfg.is_some()) {
        let sip_cfg = if let Some(url) = explicit_url {
            AlternativeProviderConfig {
                kind: TelephonyProviderKind::SipVoiceGateway,
                base_url: url,
                api_key: explicit_secret.unwrap_or_default(),
                sip_override: payload.get("sip").cloned(),
                custom_ca_pem: payload
                    .get("customCaPem")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                reject_unauthorized: payload.get("rejectUnauthorized").and_then(Value::as_bool),
                ..AlternativeProviderConfig::default()
            }
        } else if let Some(saved) = saved_sip_cfg {
            saved.clone()
        } else {
            return Err(DomainError::BadData(
                "SIP Voice Gateway URL is required.".to_string(),
            ));
        };

        let dispatcher = AlternativeTelephonyDispatcher::new();
        return match dispatcher.test_sip_voice_gateway(&sip_cfg).await {
            Ok(result) => Ok(Json(json!({
                "ok": true,
                "provider": "SipVoiceGateway",
                "statusMessage": "Your SIP voice gateway answered the test request.",
                "result": result,
            }))),
            Err(err) => Ok(Json(json!({
                "ok": false,
                "provider": "SipVoiceGateway",
                "statusMessage": err.to_string(),
            }))),
        };
    }

    let gateway_pair: Option<(String, String)> = match explicit_url {
        Some(url) => Some((url, explicit_secret.unwrap_or_default())),
        None => server_cfg.as_ref().and_then(|c| c.gateway_config()),
    };

    let Some((gw_url, gw_secret)) = gateway_pair else {
        return Err(DomainError::BadData(
            "Call and SMS Gateway is not configured on this server. Save a gateway URL and secret first."
                .to_string(),
        ));
    };

    let event = match payload
        .get("event")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("sms") => CallAndSmsGatewayEvent::Sms,
        Some("call") => CallAndSmsGatewayEvent::Call,
        _ => CallAndSmsGatewayEvent::Test,
    };

    let gw_payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
        event,
        id: Uuid::new_v4().to_string(),
        sent_at: Utc::now(),
        to: to.clone(),
        message: "This is a test request from OneUptime to check your Call and SMS Gateway."
            .to_string(),
        is_sensitive: false,
        project: None,
        actions: None,
        in_language: None,
        status_callback_url: None,
    });
    let gw_client = CallAndSmsGatewayClient::new(gw_url, gw_secret);
    let outcome = gw_client.send(event, &gw_payload).await;
    let mut resp = Map::new();
    resp.insert("ok".to_string(), json!(outcome.delivered));
    resp.insert("delivered".to_string(), json!(outcome.delivered));
    resp.insert("statusMessage".to_string(), json!(outcome.message));
    if let Some(code) = outcome.status_code {
        resp.insert("statusCode".to_string(), json!(code));
    }
    if let Some(dest) = to {
        resp.insert("to".to_string(), json!(dest));
    }
    Ok(Json(Value::Object(resp)))
}

async fn global_config_server_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Whom outage notifications reach now, and what each subject last told
    // (Node's `ServerAlertReachReader` and `ServerAlertToldReader`): each
    // `null` when it could not be read.
    Ok(Json(state.server_alert_tests.read_answer().await))
}

/// The Outage Notifications card's Send Test (Node's `ServerAlertTest.send`):
/// a test through every way master admins chose, answering for each whether
/// it took it and what the provider or the server said
/// (`ServerAlertTestAnswer`). The master admins' own email is tried on the
/// admin who pressed it alone. The alert destinations are tested one by one
/// (`.../destinations/test`), as Node tests them.
async fn global_config_test_server_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let requester_email = match props.user_id.as_deref() {
        Some(user_id) => state
            .store
            .get_user(user_id)
            .await?
            .map(|user| user.email)
            .filter(|email| !email.trim().is_empty()),
        None => None,
    };
    let results = state
        .server_alert_tests
        .send_test(requester_email.as_deref())
        .await
        .map_err(DomainError::BadData)?;
    Ok(Json(test_answer(&results)))
}

/// A destination as the Admin Dashboard is shown it (Node's
/// `ServerAlertDestinationsUtil.toRow` and `getTarget`): never a secret, a
/// key or more of an address than a log keeps. PagerDuty and Opsgenie show
/// the events address they are sent to (the crate keeps no region, which
/// Node then reads as the US one), a project on this server its id, and
/// anything else its masked address.
fn destination_row(destination: &ServerAlertDestination) -> Value {
    let target = match destination.kind.as_str() {
        "pagerDuty" => {
            let url = if destination.region.as_deref() == Some("eu") {
                "https://events.eu.pagerduty.com/v2/enqueue"
            } else {
                "https://events.pagerduty.com/v2/enqueue"
            };
            mask_webhook_address(url)
        }
        "opsgenie" => {
            let url = if destination.region.as_deref() == Some("eu") {
                "https://api.eu.opsgenie.com/v2/alerts"
            } else {
                "https://api.opsgenie.com/v2/alerts"
            };
            mask_webhook_address(url)
        }
        "projectOnThisServer" => destination.target.clone(),
        _ => mask_webhook_address(&destination.target),
    };
    json!({
        "id": destination.id,
        "kind": destination.kind,
        "name": destination.name,
        "target": target,
        "addedAt": destination.added_at,
    })
}

async fn global_config_list_alert_destinations(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let rows = destination_rows(&state, &cfg.server_alert_destinations).await;
    Ok(Json(json!({ "destinations": rows })))
}

/// The destinations as the card is shown them (Node's
/// `ServerAlertDestinationStore.toRows`): a project on this server by its
/// name, where it can be read.
async fn destination_rows(
    state: &CoreDomainState,
    destinations: &[ServerAlertDestination],
) -> Vec<Value> {
    let mut rows = Vec::with_capacity(destinations.len());
    for destination in destinations {
        let mut row = destination_row(destination);
        if destination.kind == DestinationKind::ProjectOnThisServer.name()
            && is_valid_uuid(&destination.target)
        {
            if let Ok(Some(project)) = state.store.get_project(&destination.target).await {
                if !project.name.is_empty() {
                    row["target"] = Value::String(project.name);
                }
            }
        }
        rows.push(row);
    }
    rows
}

/// Adds what a master admin sent once it is checked, and answers the
/// destinations (Node's `ServerAlertDestinationStore.add`): the card's
/// `{ destination }`, refused with why in the card's words - a name, an
/// address that is a URL, a secret's length, Slack's and Teams' hosts, a
/// project that is one of this server's.
async fn global_config_add_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let mut cfg = state.store.get_global_config().await?;
    if is_full(cfg.server_alert_destinations.len()) {
        return Err(DomainError::BadData(problems::TOO_MANY.to_string()));
    }
    let added_at = chrono::DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let destination = destination_from_input(
        payload.get("destination"),
        &Uuid::new_v4().to_string(),
        added_at,
    );
    let problem = match destination.as_ref() {
        None => Some(problems::KIND),
        Some(destination) => match destination_problem(Some(destination))
            .or_else(|| destination_server_problem(destination))
        {
            Some(problem) => Some(problem),
            // A project that is one of this server's.
            None if destination.kind == DestinationKind::ProjectOnThisServer => state
                .store
                .get_project(&destination.project_id)
                .await?
                .is_none()
                .then_some(problems::PROJECT),
            None => None,
        },
    };
    let destination = match (problem, destination) {
        (None, Some(destination)) => destination,
        (problem, _) => {
            return Err(DomainError::BadData(
                problem.unwrap_or(problems::KIND).to_string(),
            ))
        }
    };
    // Kept as Node keeps it (`toStored`).
    let stored = Value::Array(vec![destination_to_stored(&destination)]).to_string();
    cfg.server_alert_destinations
        .extend(crate::pg_store::parse_alert_destinations_json(&stored));
    let kept = cfg.server_alert_destinations.clone();
    state.store.set_global_config(cfg).await?;
    let rows = destination_rows(&state, &kept).await;
    Ok(Json(json!({ "destinations": rows })))
}

async fn global_config_remove_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let id = read_destination_id(&payload)?;
    let mut cfg = state.store.get_global_config().await?;
    let before = cfg.server_alert_destinations.len();
    cfg.server_alert_destinations.retain(|d| d.id != id);
    let removed = before != cfg.server_alert_destinations.len();
    let kept = cfg.server_alert_destinations.clone();
    state.store.set_global_config(cfg).await?;
    let rows = destination_rows(&state, &kept).await;
    Ok(Json(json!({
        "removed": removed,
        "id": id,
        "destinations": rows,
    })))
}

/// The alert destination a remove or a test names, by its id (Node's
/// `GlobalConfigAPI.readDestinationId`).
fn read_destination_id(payload: &Map<String, Value>) -> Result<String, DomainError> {
    payload
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| DomainError::BadData("Name the alert destination by its id.".to_string()))
}

/// Sends one alert destination a test (Node's `ServerAlertDestinationSender.sendTest`):
/// the event it would be sent, resolved at once where it opens an incident,
/// answering whether it took it and what it said when not (`{ took, said }`).
async fn global_config_test_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let id = read_destination_id(&payload)?;
    let cfg = state.store.get_global_config().await?;
    // Read as the job reads what is kept (`ServerAlertDestinationStore.find`).
    let stored = crate::pg_store::alert_destinations_to_stored_json(&cfg.server_alert_destinations)
        .map(Value::String);
    let destination = read_destinations(stored.as_ref())
        .into_iter()
        .find(|destination| destination.id == id)
        .ok_or_else(|| DomainError::BadData("This alert destination was removed.".to_string()))?;
    let result = state
        .server_alert_tests
        .send_destination_test(&destination)
        .await;
    Ok(Json(result.to_json()))
}

/// Builds Node's `ServerProductsAnswer` JSON (`toServerProductsAnswerJSON`).
fn build_server_products_answer(cfg: &crate::state::GlobalConfigState) -> Value {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let starting_text = env
        .get_non_empty(SERVER_PRODUCTS_ENV_VAR)
        .unwrap_or_default();
    let starting = parse_server_products_starting_value(&starting_text);
    let is_stopped = env
        .get_non_empty("DISABLE_TELEMETRY_INGESTION")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

    let saved: Option<ServerProductsSettings> =
        parse_server_products_settings(cfg.server_products_raw.as_ref()).or_else(|| {
            let explicit_off: Vec<ProductKey> = switchable_products()
                .filter(|p| cfg.server_products.get(p.as_str()) == Some(&false))
                .collect();
            if explicit_off.is_empty() {
                None
            } else {
                Some(ServerProductsSettings {
                    off: explicit_off,
                    changed_at: None,
                    changed_by_user_id: None,
                })
            }
        });

    let switched_off: Vec<ProductKey> = saved
        .as_ref()
        .map(|s| s.off.clone())
        .unwrap_or_else(|| starting.off.clone());
    let off = server_products_off(saved.as_ref(), &starting.off, is_stopped);
    let should_suggest_stopping = !is_stopped
        && TELEMETRY_INGESTION_PRODUCTS
            .iter()
            .all(|p| off.contains_key(p));

    let mut off_json = Map::new();
    for product in ProductKey::ALL {
        if let Some(reason) = off.get(product) {
            off_json.insert(
                product.as_str().to_string(),
                Value::String(reason.as_str().to_string()),
            );
        }
    }
    let switched_off_json: Vec<Value> = switched_off
        .iter()
        .map(|p| Value::String(p.as_str().to_string()))
        .collect();
    let preset_json = preset_of(&switched_off)
        .map(|p| Value::String(p.as_str().to_string()))
        .unwrap_or(Value::Null);
    let source = if saved.is_some() {
        "saved"
    } else {
        "starting-value"
    };
    let changed_at = saved.as_ref().and_then(|s| s.changed_at.clone());

    json!({
        "off": Value::Object(off_json),
        "switchedOff": switched_off_json,
        "preset": preset_json,
        "source": source,
        "startingValue": starting_text.trim(),
        "startingValueUnknownNames": starting.unknown_names,
        "isTelemetryIngestionStopped": is_stopped,
        "shouldSuggestStoppingIngestion": should_suggest_stopping,
        "changedAt": changed_at,
    })
}

/// A master admin's, or the master API key's, as Node's
/// `isAuthorizedMasterAdminOrMasterApiKeyMiddleware` has it.
async fn global_config_get_server_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin_or_master_api_key(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(build_server_products_answer(&cfg)))
}

async fn global_config_set_server_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let mut cfg = state.store.get_global_config().await?;
    let now_iso =
        iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());

    let new_off: Vec<ProductKey> = if let Some(preset_val) = payload.get("preset") {
        let preset = preset_val
            .as_str()
            .and_then(ServerProductsPreset::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose a preset: monitoring-and-status-pages, incident-response or everything."
                        .to_string(),
                )
            })?;
        preset.off()
    } else if payload.contains_key("product") || payload.contains_key("isOn") {
        let product = payload
            .get("product")
            .and_then(Value::as_str)
            .and_then(ProductKey::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose one of the products, by its key, such as logs or status-pages."
                        .to_string(),
                )
            })?;
        let is_on = payload
            .get("isOn")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to switch the product on: isOn must be true or false.".to_string(),
                )
            })?;
        if !product.is_switchable() {
            return Err(DomainError::BadData(
                "Users, Teams and Project Settings are always on: every project needs them to run itself.".to_string(),
            ));
        }
        let env = EnvSource::from_process_env().unwrap_or_default();
        let starting = parse_server_products_starting_value(
            &env.get_non_empty(SERVER_PRODUCTS_ENV_VAR)
                .unwrap_or_default(),
        );
        let mut current_off = parse_server_products_settings(cfg.server_products_raw.as_ref())
            .map(|s| s.off)
            .unwrap_or_else(|| {
                let from_map: Vec<ProductKey> = switchable_products()
                    .filter(|p| cfg.server_products.get(p.as_str()) == Some(&false))
                    .collect();
                if from_map.is_empty() {
                    starting.off
                } else {
                    from_map
                }
            });
        if is_on {
            current_off.retain(|p| *p != product);
        } else if !current_off.contains(&product) {
            current_off.push(product);
        }
        switchable_products()
            .filter(|p| current_off.contains(p))
            .collect()
    } else {
        return Err(DomainError::BadData(
            "Choose a preset or a product to switch.".to_string(),
        ));
    };

    let off_strings: Vec<Value> = new_off
        .iter()
        .map(|p| Value::String(p.as_str().to_string()))
        .collect();
    cfg.server_products_raw = Some(json!({
        "off": off_strings,
        "changedAt": now_iso,
        "changedByUserId": props.user_id,
    }));
    let mut map = BTreeMap::new();
    for p in switchable_products() {
        map.insert(p.as_str().to_string(), !new_off.contains(&p));
    }
    cfg.server_products = map;
    state.store.set_global_config(cfg.clone()).await?;
    Ok(Json(build_server_products_answer(&cfg)))
}

/// The server's master API key as a master admin reads it (Node's
/// `GET /global-config/master-api-key`): never the key itself.
async fn global_config_get_master_api_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(master_api_key_state(&state).await?))
}

/// A master admin makes a new master API key (Node's
/// `POST /global-config/master-api-key`), once their session confirmed it's
/// theirs: the key before it stops working at once. It is shown this once,
/// and kept as Node keeps it, hashed.
async fn global_config_rotate_master_api_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let key = generate_random_secret_uuid();
    let mut cfg = state.store.get_global_config().await?;
    cfg.master_api_key_hash = Some(master_api_key_hash(&key, &state.config.encryption_secret));
    cfg.master_api_key_hint = Some(secret_hint(&key));
    cfg.is_master_api_key_enabled = true;
    cfg.master_api_key_created_at_ms = Some(state.now_ms());
    cfg.master_api_key_created_by_user_id = props.user_id.clone();
    state.store.set_global_config(cfg).await?;
    let mut answer = master_api_key_state(&state).await?;
    answer["masterApiKey"] = Value::from(key);
    Ok(no_store_json(StatusCode::OK, answer))
}

/// Node's `toMasterApiKeyStateJSON(getMasterApiKeyState())`: whether a key
/// is set and on, when it was made and by whom, and its last characters.
async fn master_api_key_state(state: &CoreDomainState) -> Result<Value, DomainError> {
    let cfg = state.store.get_global_config().await?;
    let is_set = cfg.master_api_key_hash.is_some_and(|hash| !hash.is_empty());
    let maker = cfg.master_api_key_created_by_user_id.filter(|_| is_set);
    let created_by_name = match maker {
        Some(user_id) => state
            .store
            .get_user(&user_id)
            .await?
            .and_then(|user| maker_name(&user)),
        None => None,
    };
    Ok(json!({
        "isSet": is_set,
        "isEnabled": cfg.is_master_api_key_enabled,
        "createdAt": cfg.master_api_key_created_at_ms.filter(|_| is_set).and_then(iso_millis),
        "createdByName": created_by_name,
        "hint": cfg.master_api_key_hint.filter(|hint| is_set && !hint.is_empty()),
    }))
}

/// What a master API key's maker is called: their name, else their email.
fn maker_name(user: &UserRecord) -> Option<String> {
    [user.name.trim(), user.email.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
}

// ============================================================================
// IPWhitelistAPI & CustomFieldDefinitionAPI
// ============================================================================

async fn get_ip_whitelist(
    State(state): State<Arc<CoreDomainState>>,
) -> Result<Json<Value>, DomainError> {
    let list: Vec<String> = state
        .config
        .ip_whitelist_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    Ok(Json(json!({ "ipWhitelist": list })))
}

/// What the option editor asks while a dropdown field is edited (Node's
/// `CustomFieldDefinitionAPI.getOptionUsage`, `GET` or `POST
/// /<field route>/:id/option-usage`): how many of the project's records hold
/// each value of the field, the most held first - its options and any value
/// that is no longer one - and which fields of other resources copy its
/// value, so the editor can say what renaming or removing an option
/// touches.
///
/// Asked as Node's `getCustomFieldOptionUsage` asks it: the field is read
/// with the caller's own permissions, in their project (`findOneById`), and
/// only then is the caller held to what editing the field takes
/// (`ModelPermission.checkTableWritePermission`): a field of another project,
/// or one they may not read, tells them nothing.
async fn handle_option_usage(
    state: Arc<CoreDomainState>,
    (table_path, table_name): (&'static str, &'static str),
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    if !is_uuid_text(&id) {
        return Err(DomainError::BadData(invalid_id_format(&id)));
    }
    let project_id = assert_tenant_scoped(&props)?;
    let model = find_table(table_name)
        .map(ModelPermissions::for_table)
        .ok_or_else(|| DomainError::Internal(format!("No table is named {table_name}.")))?;
    check_model_permissions(&model, &props, DatabaseRequestType::Read)?;
    let found = state
        .store
        .get_custom_field_definition_project(table_path, &id)
        .await?;
    if !found.is_some_and(|project| project.eq_ignore_ascii_case(&project_id)) {
        return Err(DomainError::NotFound(
            CUSTOM_FIELD_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    // What editing the project's fields of this kind takes: a credential that
    // may make changes and, but for a master admin, a grant to update them,
    // on the plan an update needs.
    assert_credential_can_write(&props)?;
    if !props.is_root && !props.is_master_admin {
        check_table_level_permissions(&model, &props, DatabaseRequestType::Update)?;
    }
    let usage = state
        .store
        .get_custom_field_definition(table_path, &id)
        .await?
        .filter(|definition| definition.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound(CUSTOM_FIELD_NOT_FOUND_MESSAGE.to_string()))?;
    let values: Vec<Value> = usage
        .values
        .iter()
        .map(|held| json!({ "value": held.value, "count": held.count }))
        .collect();
    let copied_by: Vec<Value> = usage
        .copied_by
        .iter()
        .map(|copier| json!({ "resource": copier.resource, "fieldName": copier.field_name }))
        .collect();
    Ok(no_cache_json(json!({
        "values": values,
        "copiedBy": copied_by,
    })))
}

/// What asking about a custom field that is not there answers (Node's
/// `getCustomFieldOptionUsage`): one of another project, deleted or with no
/// name is not there either.
pub const CUSTOM_FIELD_NOT_FOUND_MESSAGE: &str = "Custom field not found.";

/// Node's `ObjectID.validateUUID` refusal: the value as `refusedValue` shows
/// it, at most 80 characters and then a mark.
fn invalid_id_format(id: &str) -> String {
    format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )
}

// ============================================================================
// NotificationAPI (Recharge bounds 20..=1000 & Auto-Recharge State)
// ============================================================================

/// A project's owner, or whoever manages its billing, recharges its SMS
/// and call balance (Node's `POST /notification/recharge`), checked as Node
/// checks it. Node then charges the project's card - or the cloud
/// marketplace that bills it - and only once paid adds the amount
/// (`NotificationService.chargeAndCredit`). This server cannot take that
/// payment yet, so it adds nothing: a balance is never given away.
async fn notification_recharge(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    assert_credential_can_write(&props)?;

    let amount = payload
        .get("amount")
        .and_then(recharge_amount)
        .filter(|amount| *amount != 0.0 && !amount.is_nan())
        .ok_or_else(|| DomainError::BadData("Invalid amount".to_string()))?;
    if amount > 1000.0 {
        return Err(DomainError::BadData(
            "Amount cannot be greater than 1000".to_string(),
        ));
    }
    if amount < 20.0 {
        return Err(DomainError::BadData(
            "Amount cannot be less than 20".to_string(),
        ));
    }

    let project_id = payload
        .get("projectId")
        .and_then(wire_text)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| DomainError::BadData("Invalid projectId".to_string()))?;
    if props.tenant_access(&project_id).is_none() {
        return Err(DomainError::BadData(
            "Permission for this user not found".to_string(),
        ));
    }
    if !holds_any_of(
        &props,
        &project_id,
        &["ProjectOwner", "ManageProjectBilling"],
    ) {
        return Err(DomainError::BadData(
            "User does not have permission to recharge. You need any one of these permissions - ProjectOwner, CanManageProjectBilling"
                .to_string(),
        ));
    }
    if !state.config.billing_enabled {
        return Err(DomainError::BadData("Billing is not enabled".to_string()));
    }
    if state.billing_provider.is_some() {
        crate::billing_projects::recharge_sms_or_call_balance(&state, &project_id, amount).await?;
        return Ok(Json(json!({})));
    }
    Err(DomainError::BadData(
        RECHARGE_CANNOT_BE_PAID_MESSAGE.to_string(),
    ))
}

/// What a recharge answers while this server cannot take its payment.
pub const RECHARGE_CANNOT_BE_PAID_MESSAGE: &str = "This server cannot take the payment for a recharge yet, so no balance was added and nothing was charged.";

/// The amount a recharge asks for, read as Node reads `amount`
/// (`JSONFunctions.deserializeValue`): a number, a `PositiveNumber`, or text
/// read as JavaScript's `parseInt` reads it; anything else is no amount.
fn recharge_amount(value: &Value) -> Option<f64> {
    match deserialize_value(value, false).ok()? {
        WireValue::Number(number) => number.as_f64(),
        WireValue::TaggedNumber {
            object_type: ObjectType::PositiveNumber,
            value,
        } => Some(value as f64),
        WireValue::String(text) => Some(parse_int(&text)),
        _ => None,
    }
}

/// JavaScript's `parseInt(text)`: the integer `text` begins with, after
/// white space and a sign, in hexadecimal after `0x`; NaN when there is none.
fn parse_int(text: &str) -> f64 {
    let text = text.trim_start();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = match text.get(..2) {
        Some("0x" | "0X") => (16, &text[2..]),
        _ => (10, text),
    };
    let leading: Vec<u32> = digits.chars().map_while(|c| c.to_digit(radix)).collect();
    if leading.is_empty() {
        return f64::NAN;
    }
    sign * leading.into_iter().fold(0.0, |total, digit| {
        total * f64::from(radix) + f64::from(digit)
    })
}

/// A JSON value's text as Node's `toString()` of what
/// `JSONFunctions.deserializeValue` makes of it: a string, a tagged value's
/// own text (an `ObjectID`'s, say), or a number's digits.
fn wire_text(value: &Value) -> Option<String> {
    match deserialize_value(value, false).ok()? {
        WireValue::String(text) | WireValue::TaggedString { value: text, .. } => Some(text),
        WireValue::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// What Auto Recharge of the project's SMS and call balance would do now
/// (Node's `AutoRechargeStateRequest.getState`): for the project's members,
/// whatever credential they came with, and for master admins.
async fn notification_auto_recharge_state(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let project_id = props
        .tenant_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
    if !is_project_member(&props, &project_id) && !props.is_master_admin {
        return Err(DomainError::BadData(
            "You do not have access to this project".to_string(),
        ));
    }
    if !state.config.billing_enabled {
        return Ok(no_cache_json(json!({ "state": "Off" })));
    }
    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;
    let computed =
        crate::billing_projects::compute_sms_or_call_auto_recharge_state(&state, &project).await;
    Ok(no_cache_json(json!({ "state": computed })))
}

// ============================================================================
// DomainAPI + ACME
// ============================================================================

async fn domain_check_txt(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let domain_id = parse_uuid(&id, "The domain ID is not valid.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditProjectDomain"],
        "You do not have permission to verify this domain.",
    )?;
    let mut domain = state
        .store
        .get_domain(&domain_id)
        .await?
        .filter(|d| d.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(DOMAIN_NOT_CHANGEABLE_MESSAGE.to_string()))?;

    let normalized_name = custom_domains::normalize_dns_name(&domain.domain);
    let expected_token = domain.verification_token.trim().to_string();

    if domain.is_verified {
        let check = DnsRecordCheck {
            record_type: DnsRecordType::TXT,
            name: normalized_name,
            expected_value: expected_token.clone(),
            found_values: if expected_token.is_empty() {
                Vec::new()
            } else {
                vec![expected_token]
            },
            outcome: DnsRecordCheckOutcome::Found,
            addresses: None,
            reached_oneuptime: None,
            http_status: None,
            lookup_error: None,
            checked_at: iso_millis(state.now_ms()),
        };
        let body = serde_json::to_value(CustomDomainDnsCheckResult {
            is_verified: true,
            records: vec![check],
            certificate: None,
        })
        .map_err(|err| DomainError::Internal(format!("serializing check-txt result: {err}")))?;
        return Ok(Json(body));
    }

    if expected_token.is_empty() {
        return Err(DomainError::BadData(
            "This domain has no verification text. Delete it and add it again.".to_string(),
        ));
    }

    let outcome = state
        .domain_verifier
        .verify_txt(&domain.domain, &expected_token)
        .await?;
    let check = custom_domains::txt_check_from_outcome(
        &domain.domain,
        &expected_token,
        &outcome,
        state.now_ms(),
    );
    if check.is_found() {
        domain.is_verified = true;
        state.store.upsert_domain(domain).await?;
    }
    let body = serde_json::to_value(CustomDomainDnsCheckResult {
        is_verified: check.is_found(),
        records: vec![check],
        certificate: None,
    })
    .map_err(|err| DomainError::Internal(format!("serializing check-txt result: {err}")))?;
    Ok(Json(body))
}

async fn get_acme_challenge(
    State(state): State<Arc<CoreDomainState>>,
    Path(token): Path<String>,
) -> Result<Response, DomainError> {
    let Some(challenge) = state.store.get_acme_challenge(&token).await? else {
        return Err(DomainError::NotFound("Challenge not found".to_string()));
    };
    let mut resp = (StatusCode::OK, challenge.challenge).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    Ok(resp)
}

// ============================================================================
// GitHubAPI (OAuth callback, Install URLs, Installation Choices, Webhook HMAC)
// ============================================================================

/// GitHub sends the browser back here (Node's `ConnectCallback.route` +
/// `GitHubAPI`, #13945): always redirects (302) with browser-bound state checks,
/// provider `?error=` handling, `setup_action` redirects, and installation choices.
async fn github_auth_callback(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Response {
    github::handle_auth_callback(&state, &headers, qp).await
}

/// What connecting GitHub answers once the person may: this server does
/// not connect it yet.
pub const GITHUB_CONNECT_NOT_SERVED_MESSAGE: &str =
    "Connecting GitHub is not served by this OneUptime server yet.";

async fn github_install_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    github::handle_install_url(&state, &headers, qp).await
}

async fn github_connect_existing_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    github::handle_connect_existing_url(&state, &headers, qp).await
}

/// What a callback whose state cannot be spent is told (Node's
/// `ConnectCallbackError.LinkInvalid` refusal).
pub const GITHUB_CONNECT_LINK_INVALID_MESSAGE: &str = "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser.";

/// Re-checks whether the user who started a GitHub connection may still finish it
/// in `project_id` (Node's `GitHubConnectAccess.assertMayFinish`).
pub(crate) async fn assert_may_finish_github_connect_for_ids(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
) -> Result<(), DomainError> {
    let started = GitHubConnectStateRecord {
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        expires_at_ms: 0,
    };
    let props = started_by_props(state, &started)
        .await?
        .ok_or_else(github_connect_refusal)?;
    assert_on_plan(state, &props, PlanType::Growth)?;
    if !holds_any_project_permission(&props, project_id, CODE_REPOSITORY_CREATE_PERMISSIONS) {
        return Err(github_connect_refusal());
    }
    Ok(())
}

/// The props of whoever started a connection, read now (Node's
/// `WorkspaceOAuthCallbackAccess.getStartedByProps`): their permissions and
/// teams in the project, the project's plan, and whether they are a master
/// admin. `None` when they may no longer act in the project: it is gone or
/// blocked, they are blocked, or they are no longer a member.
async fn started_by_props(
    state: &CoreDomainState,
    started: &GitHubConnectStateRecord,
) -> Result<Option<InteractionProps>, DomainError> {
    let auth = state.auth.as_ref();
    let (project_id, user_id) = (started.project_id.as_str(), started.user_id.as_str());
    let Some(project) = auth.get_project(project_id).await? else {
        return Ok(None);
    };
    if project.is_blocked || auth.is_user_blocked(user_id).await? {
        return Ok(None);
    }
    let Some(access) = auth
        .get_user_tenant_permissions(user_id, project_id)
        .await?
    else {
        return Ok(None);
    };
    let is_master_admin = state
        .store
        .get_user(user_id)
        .await?
        .is_some_and(|user| user.is_master_admin);
    Ok(Some(InteractionProps {
        user_type: if is_master_admin {
            UserType::MasterAdmin
        } else {
            UserType::User
        },
        is_master_admin,
        user_tenant_access_permission: HashMap::from([(project_id.to_string(), access)]),
        user_team_ids: auth.get_user_team_ids(user_id, project_id).await?,
        current_plan: project.current_plan,
        is_subscription_unpaid: project.is_subscription_unpaid,
        ..InteractionProps::for_user(user_id, Some(project_id))
    }))
}

/// What refuses a GitHub connection the caller may not start (Node's
/// `GITHUB_CONNECT_PERMISSION_MESSAGE`): one answer, whichever check failed.
pub const GITHUB_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to add code repositories to this project.";

/// Who may add a code repository (CodeRepository's `@TableAccessControl`).
const CODE_REPOSITORY_CREATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "CreateCodeRepository",
];

/// What a project's plan answers when it cannot be read (Node's
/// `CallerPlan.PLAN_UNKNOWN_MESSAGE`).
pub const PLAN_UNKNOWN_MESSAGE: &str = "OneUptime could not confirm which plan this project is on, so nothing was changed. Please try again in a moment.";

/// What a project whose subscription is unpaid is told (Node's
/// `BillingPermissions`).
pub use ou_db_pg::SUBSCRIPTION_UNPAID_MESSAGE;

/// Whoever starts connecting GitHub to a project must be a member who may
/// add code repositories to it, with a credential that may write, on a plan
/// that has them (Node's `GitHubConnectAccess.assertMayStart`). Each
/// refusal of who they are says the one thing; the plan says its own.
pub(crate) fn assert_may_start_github_connect(
    state: &CoreDomainState,
    props: &InteractionProps,
) -> Result<(String, String), DomainError> {
    assert_credentials_present(props)?;
    let project_id = props
        .tenant_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
    let user_id =
        assert_authenticated_project_member(props, &project_id).map_err(github_connect_refused)?;
    assert_credential_can_write(props).map_err(github_connect_refused)?;
    assert_on_plan(state, props, PlanType::Growth)?;
    if !holds_any_project_permission(props, &project_id, CODE_REPOSITORY_CREATE_PERMISSIONS) {
        return Err(github_connect_refusal());
    }
    Ok((project_id, user_id))
}

/// The one refusal of who is connecting GitHub, as Node says it.
fn github_connect_refusal() -> DomainError {
    DomainError::NotAuthorized(GITHUB_CONNECT_PERMISSION_MESSAGE.to_string())
}

/// Any refusal of who is connecting GitHub, said as the one refusal.
fn github_connect_refused(_refusal: DomainError) -> DomainError {
    github_connect_refusal()
}

/// A feature that needs `required` is refused a project on a lower plan
/// (Node's `BillingPermissions.checkFeatureIsOnPlan`): while billing is on,
/// for anybody held to a plan - a master admin is held to none - a plan that
/// cannot be read, an unpaid subscription and a lower plan each refuse.
fn assert_on_plan(
    state: &CoreDomainState,
    props: &InteractionProps,
    required: PlanType,
) -> Result<(), DomainError> {
    if !state.config.billing_enabled || props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(plan) = props.current_plan else {
        return Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
    };
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    if plan.satisfies(required) {
        return Ok(());
    }
    Err(DomainError::PaymentRequired(plan_required_message(
        required,
    )))
}

async fn github_installation_choices(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    github::handle_installation_choices(&state, &headers, qp).await
}

async fn github_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_github_webhook(&state, &headers, body).await
}

async fn gitlab_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::GitLab,
        None,
        &headers,
        body,
    )
    .await
}

async fn gitlab_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::GitLab,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}

async fn forgejo_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Forgejo,
        None,
        &headers,
        body,
    )
    .await
}

async fn forgejo_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Forgejo,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}

async fn gitea_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Gitea,
        None,
        &headers,
        body,
    )
    .await
}

async fn gitea_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Gitea,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}
