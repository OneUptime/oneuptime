//! Wave 1 (`#13739`) — `FileAPI`, `CustomFieldFileAPI`, `GlobalConfigAPI`, `IPWhitelistAPI`,
//! `CustomFieldDefinitionAPI`, `NotificationAPI`, `CustomDomainRoutes` (`StatusPageDomain`,
//! `DashboardDomain`, `FormDomain`), `DomainAPI`, `AcmeChallengeAPI`, and `GitHubAPI`.

use crate::custom_domains::{
    self, CustomDomainDnsCheckResult, DnsRecordCheck, DnsRecordCheckOutcome, DnsRecordType,
};
use crate::github;
use crate::reauthentication;
use crate::state::{
    CoreDomainState, CustomDomainKind, CustomDomainRecord, GitHubConnectStateRecord,
    ServerAlertDestination, StoredFileRecord, UserRecord,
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
use ou_auth::HttpProtocol;
use ou_base_api::session_token::is_uuid_text;
use ou_base_api::HEADER_PROJECT_ID;
use ou_config::EnvSource;
use ou_crypto::{decrypt_with_rotation, ENCRYPTED_VALUE_PREFIX};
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
use ou_wire::{deserialize_value, ObjectType, WireValue, HEADER_TENANT_ID};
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

    // Mount shared CustomDomainRoutes for StatusPageDomain, DashboardDomain, and FormDomain.
    for kind in [
        CustomDomainKind::StatusPage,
        CustomDomainKind::Dashboard,
        CustomDomainKind::Form,
    ] {
        let base = kind.crud_path();
        router = router
            .route(
                &format!("{base}/verify-cname/{{id}}"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_verify_cname(st, kind, id, headers, qp).await
                    },
                ),
            )
            .route(
                &format!("{base}/check-dns/{{id}}"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_check_dns(st, kind, id, headers, qp).await
                    },
                ),
            )
            .route(
                &format!("{base}/order-ssl/{{id}}"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_order_ssl(st, kind, id, headers, qp).await
                    },
                ),
            )
            .route(
                &format!("{base}/reissue-ssl/{{id}}"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_reissue_ssl(st, kind, id, headers, qp).await
                    },
                ),
            )
            .route(
                &format!("{base}/server-readiness"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_server_readiness(st, kind, headers, qp).await
                    },
                ),
            )
            .route(
                &format!("{base}/certificates/{{parentId}}"),
                get(
                    move |State(st): State<Arc<CoreDomainState>>,
                          Path(parent_id): Path<String>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>| async move {
                        handle_certificates(st, kind, parent_id, headers, qp).await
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
fn build_file_response(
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

/// Whether `user` has any local sign-in setting saved that SSO-only clearing
/// counts and removes (Node's `hasLocalSignInSettings` in `LocalSignInClearing.ts`).
fn user_has_saved_local_sign_in(u: &UserRecord) -> bool {
    u.has_local_sign_in
        || u.password_hash.is_some()
        || u.reset_password_token_hash.is_some()
        || u.enable_two_factor_auth
        || !u.totp_authenticators.is_empty()
        || !u.backup_code_hashes.is_empty()
        || !u.webauthn_credentials.is_empty()
}

/// Builds one channel status entry matching Node's `ServerChannelStatus`.
fn build_server_channel_status(
    channel: &str,
    configured: bool,
    set_up_problem: Option<&str>,
    health: Option<&Value>,
) -> Value {
    let entry = health
        .and_then(|h| h.get(channel))
        .and_then(Value::as_object);
    let last_worked_at = entry
        .and_then(|e| e.get("lastWorkedAt").or_else(|| e.get("lastSucceededAt")))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let failing_since = entry
        .and_then(|e| e.get("failingSince"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let last_failure = entry
        .and_then(|e| e.get("lastFailure"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty());
    let (state, problem) = if !configured || set_up_problem.is_some() {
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
    } else if failing_since.is_some() {
        ("failing", None)
    } else if last_worked_at.is_some() {
        ("working", None)
    } else {
        ("untested", None)
    };
    json!({
        "channel": channel,
        "state": state,
        "hasWorked": last_worked_at.is_some(),
        "lastWorkedAt": last_worked_at,
        "failingSince": if state == "failing" { failing_since } else { None },
        "lastFailure": if state == "failing" { last_failure } else { None },
        "setUpProblem": problem,
    })
}

async fn global_config_sending_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let health = cfg.server_sending_health.as_ref();
    let email = build_server_channel_status(
        "email",
        cfg.email_configured,
        cfg.email_set_up_problem.as_deref(),
        health,
    );
    let sms = build_server_channel_status(
        "sms",
        cfg.twilio_configured && cfg.sms_set_up_problem.is_none(),
        cfg.sms_set_up_problem.as_deref(),
        health,
    );
    let call = build_server_channel_status(
        "call",
        cfg.twilio_configured && cfg.call_set_up_problem.is_none(),
        cfg.call_set_up_problem.as_deref(),
        health,
    );
    let push = build_server_channel_status(
        "push",
        !cfg.disable_push_notifications,
        if cfg.disable_push_notifications {
            Some("Push notifications are turned off on this server.")
        } else {
            None
        },
        health,
    );
    Ok(Json(json!({
        "channels": [email, sms, call, push],
        "globalProbes": Value::Null,
        "health": Value::Null,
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
    let extended = ["whatsapp", "telegram"]
        .into_iter()
        .map(|ch| {
            let entry = health.and_then(|h| h.get(ch)).and_then(Value::as_object);
            let last_worked = entry
                .and_then(|e| e.get("lastWorkedAt").or_else(|| e.get("lastSucceededAt")))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let failing_since = entry
                .and_then(|e| e.get("failingSince"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let last_failure = entry
                .and_then(|e| e.get("lastFailure"))
                .and_then(Value::as_str)
                .filter(|s| !s.trim().is_empty());
            let state_str = if failing_since.is_some() {
                "failing"
            } else if last_worked.is_some() {
                "working"
            } else {
                "not-set-up"
            };
            json!({
                "channel": ch,
                "state": state_str,
                "lastWorkedAt": last_worked,
                "failingSince": failing_since,
                "lastFailure": last_failure,
                "credentialsCheckedAt": Value::Null,
                "credentialsUnchecked": Value::Null,
                "isCredentialsRefused": false,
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
        .filter(|u| !u.is_master_admin && user_has_saved_local_sign_in(u))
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
    let users = state.store.list_users().await?;
    let mut cleared = 0usize;
    for mut u in users {
        if !u.is_master_admin && user_has_saved_local_sign_in(&u) {
            u.has_local_sign_in = false;
            u.password_hash = None;
            u.password_salt = None;
            u.reset_password_token_hash = None;
            u.reset_password_expires_at_ms = None;
            u.enable_two_factor_auth = false;
            u.totp_authenticators.clear();
            u.backup_code_hashes.clear();
            u.webauthn_credentials.clear();
            u.sessions_without_sso = 0;
            state.store.upsert_user(u).await?;
            cleared += 1;
        }
    }
    Ok(Json(json!({ "peopleCleared": cleared })))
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

    let email_done = cfg.email_configured && cfg.email_set_up_problem.is_none();
    let https_done = state.config.http_protocol == HttpProtocol::Https;
    let signups_done = cfg.disable_signup;
    let sms_done = cfg.twilio_configured;
    let outage_done = !cfg.server_alert_destinations.is_empty();
    let push_done = !cfg.disable_push_notifications;

    let mut checks = Vec::new();
    let mut open_required = Vec::new();

    for (id, tier, done, status_ov, reason, tests) in [
        (
            "email",
            "required",
            email_done,
            if email_done { Some("untested") } else { None },
            cfg.email_set_up_problem.as_deref(),
            if email_done { vec!["email"] } else { vec![] },
        ),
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
        (
            "sms-and-calls",
            "recommended",
            sms_done,
            None,
            cfg.sms_set_up_problem.as_deref(),
            if sms_done {
                vec!["sms", "call"]
            } else {
                vec![]
            },
        ),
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
        // Email configured & untested counts as done only once tested, or if
        // serverSendingHealth records lastWorkedAt.
        let email_worked = id == "email"
            && email_done
            && cfg
                .server_sending_health
                .as_ref()
                .and_then(|h| h.get("email"))
                .and_then(|e| e.get("lastWorkedAt").or_else(|| e.get("lastSucceededAt")))
                .and_then(Value::as_str)
                .is_some();
        let effective_ov = if id == "email" && email_worked {
            Some("done")
        } else {
            status_ov
        };
        let (row, is_finished) = make_check(id, tier, done, effective_ov, reason, tests);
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

    Ok(json!({
        "checks": checks,
        "openRequired": open_required,
        "isHiddenForReader": is_hidden_for_reader,
    }))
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

fn decrypt_server_telephony_secret(state: &CoreDomainState, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !state.config.encryption_secret.is_empty() {
        decrypt_with_rotation(
            trimmed,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )
        .ok()
    } else {
        Some(trimmed.to_string())
    }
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
                raw.and_then(|s| decrypt_server_telephony_secret(&state, &s))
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
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "destinationCount": cfg.server_alert_destinations.len(),
        "enabled": !cfg.server_alert_destinations.is_empty(),
    })))
}

async fn global_config_test_server_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "sent": true,
        "deliveredCount": cfg.server_alert_destinations.len(),
    })))
}

/// What stands for the part of an address a destination's row leaves out
/// (Node's `WebhookAddressMask.MASK`).
const ADDRESS_MASK: &str = "•••";

/// A destination's address as Node's `WebhookAddressMask.mask` keeps it: its
/// scheme, host and port, and "/•••" when anything else was left out - a
/// user and password, a path, a query or a fragment, where a webhook's
/// address carries its secret. An address that is not an http(s) address
/// with a host read here (letters, digits and `-._~!$&'()*+,;=`; Node also
/// reads an IPv6 literal or a name in another script) is the mask alone;
/// nothing is nothing.
fn mask_address(address: &str) -> String {
    let text = address.trim();
    if text.is_empty() {
        return String::new();
    }
    let Some((scheme, rest)) = text.split_once(':') else {
        return ADDRESS_MASK.to_string();
    };
    let scheme = scheme.to_ascii_lowercase();
    let default_port: u16 = match scheme.as_str() {
        "http" => 80,
        "https" => 443,
        _ => return ADDRESS_MASK.to_string(),
    };
    // The authority follows any slashes, and ends where the path, the query
    // or the fragment starts.
    let rest = rest.trim_start_matches(['/', '\\']);
    let (authority, tail) = rest.split_at(rest.find(['/', '\\', '?', '#']).unwrap_or(rest.len()));
    let (user_info, host_and_port) = authority.rsplit_once('@').unwrap_or(("", authority));
    let (host, port) = host_and_port.split_once(':').unwrap_or((host_and_port, ""));
    let port = if port.is_empty() {
        Some(default_port)
    } else if port.bytes().all(|b| b.is_ascii_digit()) {
        port.parse::<u16>().ok()
    } else {
        None
    };
    let is_readable_host = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"-._~!$&'()*+,;=".contains(&b));
    let (true, Some(port)) = (is_readable_host, port) else {
        return ADDRESS_MASK.to_string();
    };
    let host = host.to_ascii_lowercase();
    let origin = if port == default_port {
        format!("{scheme}://{host}")
    } else {
        format!("{scheme}://{host}:{port}")
    };
    let (path, after_path) = tail.split_at(tail.find(['?', '#']).unwrap_or(tail.len()));
    let (before_fragment, fragment) = after_path.split_once('#').unwrap_or((after_path, ""));
    let query = before_fragment.strip_prefix('?').unwrap_or(before_fragment);
    let has_more = !user_info.is_empty()
        || !matches!(path, "" | "/" | "\\")
        || !query.is_empty()
        || !fragment.is_empty();
    if has_more {
        format!("{origin}/{ADDRESS_MASK}")
    } else {
        origin
    }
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
            mask_address(url)
        }
        "opsgenie" => {
            let url = if destination.region.as_deref() == Some("eu") {
                "https://api.eu.opsgenie.com/v2/alerts"
            } else {
                "https://api.opsgenie.com/v2/alerts"
            };
            mask_address(url)
        }
        "projectOnThisServer" => destination.target.clone(),
        _ => mask_address(&destination.target),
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
    let rows: Vec<Value> = cfg
        .server_alert_destinations
        .iter()
        .map(destination_row)
        .collect();
    Ok(Json(json!({ "destinations": rows })))
}

async fn global_config_add_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let input = payload
        .get("destination")
        .and_then(Value::as_object)
        .unwrap_or(&payload);
    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
    let target = input
        .get("target")
        .or_else(|| match kind {
            "projectOnThisServer" => input.get("projectId"),
            "pagerDuty" | "opsgenie" => input.get("key"),
            _ => input.get("url"),
        })
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("target is required.".to_string()))?;
    let name = input
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or_default()
        .to_string();
    let secret = input
        .get("secret")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let key = input
        .get("key")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let region = input
        .get("region")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| matches!(*s, "us" | "eu"))
        .map(str::to_string);
    let on_call_policy_id = input
        .get("onCallPolicyId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let dest = ServerAlertDestination {
        id: Uuid::new_v4().to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
        name,
        secret,
        key,
        region,
        on_call_policy_id,
        added_at: iso_millis(state.now_ms()),
    };
    let mut cfg = state.store.get_global_config().await?;
    if cfg.server_alert_destinations.len() >= 10 {
        return Err(DomainError::BadData(
            "This server has 10 alert destinations already. Remove one to add another.".to_string(),
        ));
    }
    cfg.server_alert_destinations.push(dest.clone());
    let rows: Vec<Value> = cfg
        .server_alert_destinations
        .iter()
        .map(destination_row)
        .collect();
    state.store.set_global_config(cfg).await?;
    Ok(Json(json!({
        "destination": destination_row(&dest),
        "destinations": rows,
    })))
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
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("id is required.".to_string()))?;
    let mut cfg = state.store.get_global_config().await?;
    let before = cfg.server_alert_destinations.len();
    cfg.server_alert_destinations.retain(|d| d.id != id);
    let removed = before != cfg.server_alert_destinations.len();
    let rows: Vec<Value> = cfg
        .server_alert_destinations
        .iter()
        .map(destination_row)
        .collect();
    state.store.set_global_config(cfg).await?;
    Ok(Json(json!({
        "removed": removed,
        "id": id,
        "destinations": rows,
    })))
}

async fn global_config_test_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let id = payload
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("id is required.".to_string()))?;
    let cfg = state.store.get_global_config().await?;
    if !cfg.server_alert_destinations.iter().any(|d| d.id == id) {
        return Err(DomainError::NotFound(
            "Server alert destination not found.".to_string(),
        ));
    }
    Ok(Json(
        json!({ "took": true, "said": Value::Null, "sent": true, "id": id }),
    ))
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
// CustomDomainRoutes (StatusPageDomain, DashboardDomain, FormDomain) + DomainAPI + ACME
// ============================================================================

fn cname_record_for(state: &CoreDomainState, kind: CustomDomainKind) -> &str {
    match kind {
        CustomDomainKind::StatusPage => &state.config.status_page_cname_record,
        CustomDomainKind::Dashboard => &state.config.dashboard_cname_record,
        CustomDomainKind::Form => &state.config.form_cname_record,
    }
}

async fn find_domain_caller_may_change(
    state: &CoreDomainState,
    kind: CustomDomainKind,
    id: &str,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
) -> Result<(CustomDomainRecord, String), DomainError> {
    let cname_target = cname_record_for(state, kind);
    if cname_target.trim().is_empty() {
        return Err(DomainError::BadData(
            CUSTOM_DOMAINS_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let domain_id = parse_uuid(id, "The domain ID is not valid.")?;
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    assert_credential_can_write(&props)?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        kind.update_permissions(),
        "You do not have permission to update this custom domain.",
    )?;

    // Uniform message for missing, cross-project, or out-of-scope domains.
    let Some(domain) = state.store.get_custom_domain(kind, &domain_id).await? else {
        return Err(DomainError::BadData(
            DOMAIN_NOT_CHANGEABLE_MESSAGE.to_string(),
        ));
    };
    if !domain.project_id.eq_ignore_ascii_case(&project_id) {
        return Err(DomainError::BadData(
            DOMAIN_NOT_CHANGEABLE_MESSAGE.to_string(),
        ));
    }
    Ok((domain, cname_target.to_string()))
}

async fn handle_verify_cname(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let (mut domain, cname_target) =
        find_domain_caller_may_change(&state, kind, &id, &headers, qp).await?;
    let outcome = state
        .domain_verifier
        .verify_cname(&domain.full_domain, &cname_target)
        .await?;
    if !outcome.verified {
        return Err(DomainError::BadData(outcome.message));
    }
    domain.is_cname_verified = true;
    state.store.upsert_custom_domain(domain.clone()).await?;
    let cert = custom_domains::order_cert_once_cname_is_verified(&state, &mut domain).await?;
    let body = serde_json::to_value(cert)
        .map_err(|err| DomainError::Internal(format!("serializing verification result: {err}")))?;
    Ok(Json(body))
}

async fn handle_check_dns(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    // Node's check-dns asks what changing the domain asks: verifies CNAME,
    // writes down `isCnameVerified = true` when found, orders the certificate
    // (subject to throttling), and answers `{ isVerified, records, certificate? }`.
    let (mut domain, cname_target) =
        find_domain_caller_may_change(&state, kind, &id, &headers, qp).await?;
    let diag = state
        .dns_checker
        .check_dns(&domain.full_domain, &cname_target)
        .await?;
    let check = custom_domains::dns_check_from_provider_value(
        &diag,
        &domain.full_domain,
        &cname_target,
        state.now_ms(),
    );
    if !check.is_found() {
        let result = CustomDomainDnsCheckResult {
            is_verified: false,
            records: vec![check],
            certificate: None,
        };
        let body = serde_json::to_value(result)
            .map_err(|err| DomainError::Internal(format!("serializing check-dns result: {err}")))?;
        return Ok(Json(body));
    }
    domain.is_cname_verified = true;
    state.store.upsert_custom_domain(domain.clone()).await?;
    let cert = custom_domains::order_cert_once_cname_is_verified(&state, &mut domain).await?;
    let result = CustomDomainDnsCheckResult {
        is_verified: true,
        records: vec![check],
        certificate: Some(cert),
    };
    let body = serde_json::to_value(result)
        .map_err(|err| DomainError::Internal(format!("serializing check-dns result: {err}")))?;
    Ok(Json(body))
}

async fn handle_order_ssl(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let (mut domain, _cname_target) =
        find_domain_caller_may_change(&state, kind, &id, &headers, qp).await?;
    let cert = custom_domains::order_ssl_on_demand(&state, &mut domain).await?;
    Ok(Json(cert))
}

async fn handle_reissue_ssl(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let (mut domain, _cname_target) =
        find_domain_caller_may_change(&state, kind, &id, &headers, qp).await?;
    if !domain.is_cname_verified {
        return Err(DomainError::BadData(
            "Verify the domain's CNAME record before reissuing its SSL certificate.".to_string(),
        ));
    }
    let normalized = custom_domains::normalize_dns_name(&domain.full_domain);
    match state
        .ssl_orderer
        .reissue_certificate(&domain.id, &domain.full_domain)
        .await
    {
        Ok(cert) => {
            custom_domains::clear_certificate_order_failure(&state, &normalized).await;
            domain.is_ssl_provisioned = true;
            domain.certificate_status = "Reissued".to_string();
            state.store.upsert_custom_domain(domain).await?;
            Ok(Json(cert))
        }
        Err(err) => {
            custom_domains::record_certificate_order_failure(&state, &normalized, &err.to_string())
                .await;
            Err(err)
        }
    }
}

async fn handle_server_readiness(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let cname = cname_record_for(&state, kind);
    Ok(Json(json!({
        "ready": !cname.trim().is_empty(),
        "cnameRecord": cname,
        "cnameRecordVariable": kind.cname_env_var(),
        "cnameRecordHelmValue": kind.cname_helm_value(),
    })))
}

async fn handle_certificates(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    parent_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    let pid = parse_uuid(&parent_id, "The ID is not valid.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_reads_project_records(&props, &project_id)?;
    let domains = state
        .store
        .list_custom_domains_for_parent_as_caller(kind, &pid, &props, state.config.billing_enabled)
        .await?;
    let body = custom_domains::build_certificates_response(&state, &domains).await?;
    Ok(Json(body))
}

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
    let check = custom_domains::dns_check_from_outcome(
        DnsRecordType::TXT,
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
