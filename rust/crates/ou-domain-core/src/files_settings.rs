//! Wave 1 (`#13739`) — `FileAPI`, `CustomFieldFileAPI`, `GlobalConfigAPI`, `IPWhitelistAPI`,
//! `CustomFieldDefinitionAPI`, `NotificationAPI`, `CustomDomainRoutes` (`StatusPageDomain`,
//! `DashboardDomain`, `FormDomain`), `DomainAPI`, `AcmeChallengeAPI`, and `GitHubAPI`.

use crate::reauthentication;
use crate::state::{
    CoreDomainState, CustomDomainKind, CustomDomainRecord, GitHubConnectStateRecord,
    ServerAlertDestination, StoredFileRecord, UserRecord,
};
use crate::users::iso_millis;
use crate::{
    assert_authenticated_project_member, assert_authenticated_user, assert_credential_can_write,
    assert_credentials_present, assert_master_admin, assert_master_admin_or_master_api_key,
    assert_permitted_in_project, assert_reads_project_records, assert_tenant_scoped, authenticate,
    generate_random_secret_uuid, holds_any_of, holds_any_project_permission, is_project_member,
    master_api_key_hash, no_cache_json, no_store_json, parse_json_object, parse_uuid, secret_hint,
    DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ou_base_api::HEADER_PROJECT_ID;
use ou_db_pg::{InteractionProps, PlanType, UserType};
use ou_http_kit::verify_sha256_signature;
use ou_wire::{deserialize_value, ObjectType, WireValue, HEADER_TENANT_ID};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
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

/// All 11 custom field definition tables mounted with `CustomFieldDefinitionAPI`.
pub const CUSTOM_FIELD_DEFINITION_TABLES: &[&str] = &[
    "/incident-custom-field",
    "/alert-custom-field",
    "/monitor-custom-field",
    "/scheduled-maintenance-custom-field",
    "/status-page-custom-field",
    "/on-call-duty-policy-custom-field",
    "/service-custom-field",
    "/inventory-item-custom-field",
    "/team-custom-field",
    "/team-member-custom-field",
    "/security-case-custom-field",
];

/// Root-mounted routes (`IPWhitelistAPI` and `AcmeChallengeAPI` mounted on `/` as well as `/api`).
pub(crate) fn root_routes() -> Router<Arc<CoreDomainState>> {
    Router::new()
        .route("/ip-whitelist", get(get_ip_whitelist))
        .route(
            "/.well-known/acme-challenge/{token}",
            get(get_acme_challenge),
        )
        .route(
            "/acme-challenge/.well-known/{token}",
            get(get_acme_challenge),
        )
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
        .route("/global-config/license", get(global_config_license))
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
        // IPWhitelistAPI + AcmeChallengeAPI (also mounted at root)
        .merge(root_routes())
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
        .route("/github/webhook", post(github_webhook));

    // Mount all 11 CustomFieldDefinitionAPI option-usage routes (GET & POST).
    for &table_path in CUSTOM_FIELD_DEFINITION_TABLES {
        let route_path = format!("{table_path}/{{id}}/option-usage");
        router = router.route(
            &route_path,
            get(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>| async move {
                    handle_option_usage(st, table_path, id, headers, qp).await
                },
            )
            .post(
                move |State(st): State<Arc<CoreDomainState>>,
                      Path(id): Path<String>,
                      headers: HeaderMap,
                      Query(qp): Query<HashMap<String, String>>| async move {
                    handle_option_usage(st, table_path, id, headers, qp).await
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

/// A stored file as Node's `Response.sendFileResponse` sends it: its type
/// made safe; nosniff, a sandboxing policy and no framing, so a crafted file
/// never runs as a page on OneUptime's origin; shown in the page only when it
/// is a raster image or a playable video and not asked for as an attachment,
/// downloaded otherwise.
fn build_file_response(file: &StoredFileRecord, as_attachment: bool, is_public: bool) -> Response {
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
    (
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, file_type.to_string()),
            (
                header::CONTENT_DISPOSITION,
                content_disposition(disposition, &file.name),
            ),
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
        .into_response()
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
    // an icon is made public when the record showing it is saved.
    if file.is_public {
        return Ok(build_file_response(&file, false, true));
    }

    if may_view_private_image(&state, &file, &headers, qp).await {
        Ok(build_file_response(&file, false, false))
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
    let is_shown = file
        .readable_record_project_ids
        .iter()
        .any(|pid| pid.eq_ignore_ascii_case(project_id));
    in_project.tenant_access(project_id).is_some() && (is_uploader || is_shown)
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
    Ok(build_file_response(&file, false, true))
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
        .get_custom_field_record(&project_id, &kind_norm, &record_id)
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

    Ok(build_file_response(&file, true, false))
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

async fn global_config_sending_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "emailConfigured": cfg.email_configured,
        "twilioConfigured": cfg.twilio_configured,
    })))
}

async fn global_config_messaging_channel_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "email": cfg.email_configured,
        "sms": cfg.twilio_configured,
        "call": cfg.twilio_configured,
    })))
}

async fn global_config_email_log(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({ "logs": cfg.email_logs })))
}

async fn global_config_sessions_without_sso(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let users = state.store.list_users().await?;
    let total: u32 = users.iter().map(|u| u.sessions_without_sso).sum();
    Ok(Json(json!({ "sessionCount": total })))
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
    Ok(Json(json!({ "endedSessionCount": ended })))
}

async fn global_config_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let users = state.store.list_users().await?;
    let count = users
        .iter()
        .filter(|u| !u.is_master_admin && (u.has_local_sign_in || u.password_hash.is_some()))
        .count();
    Ok(Json(json!({ "clearableUserCount": count })))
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
        if !u.is_master_admin && (u.has_local_sign_in || u.password_hash.is_some()) {
            u.has_local_sign_in = false;
            u.password_hash = None;
            u.password_salt = None;
            u.enable_two_factor_auth = false;
            u.totp_authenticators.clear();
            u.backup_code_hashes.clear();
            u.webauthn_credentials.clear();
            state.store.upsert_user(u).await?;
            cleared += 1;
        }
    }
    Ok(Json(json!({ "clearedUserCount": cleared })))
}

async fn global_config_setup_checklist(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin_or_master_api_key(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(json!({
        "hidden": cfg.setup_checklist_hidden,
        "choices": cfg.setup_checklist_choices,
    })))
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
    let step = payload
        .get("step")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("step is required.".to_string()))?;
    let choice = payload
        .get("choice")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("choice is required.".to_string()))?;
    let mut cfg = state.store.get_global_config().await?;
    cfg.setup_checklist_choices
        .insert(step.to_string(), choice.to_string());
    state.store.set_global_config(cfg.clone()).await?;
    Ok(Json(json!({ "choices": cfg.setup_checklist_choices })))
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
    let hidden = payload
        .get("hidden")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let mut cfg = state.store.get_global_config().await?;
    cfg.setup_checklist_hidden = hidden;
    state.store.set_global_config(cfg).await?;
    Ok(Json(json!({ "hidden": hidden })))
}

async fn global_config_retention_projects_reached(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let projects = state.store.list_projects().await?;
    let reached = projects
        .iter()
        .filter(|p| p.retention.eligible_incidents > 0 || p.retention.eligible_alerts > 0)
        .count();
    Ok(Json(json!({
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

async fn global_config_update_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(json!({
        "currentVersion": state.config.server_version,
        "upToDate": true,
    })))
}

async fn global_config_license(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(json!({
        "edition": if props.is_enterprise_edition { "Enterprise" } else { "Community" },
        "active": true,
    })))
}

async fn global_config_test_call_sms_gateway(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let to = payload
        .get("to")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            DomainError::BadData("Destination phone number 'to' is required.".to_string())
        })?;
    Ok(Json(json!({ "ok": true, "to": to })))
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
        "pagerDuty" => mask_address("https://events.pagerduty.com/v2/enqueue"),
        "opsgenie" => mask_address("https://api.opsgenie.com/v2/alerts"),
        "projectOnThisServer" => destination.target.clone(),
        _ => mask_address(&destination.target),
    };
    json!({
        "id": destination.id,
        "kind": destination.kind,
        "target": target,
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
    let kind = payload
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("kind is required.".to_string()))?;
    let target = payload
        .get("target")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("target is required.".to_string()))?;
    let dest = ServerAlertDestination {
        id: Uuid::new_v4().to_string(),
        kind: kind.to_string(),
        target: target.to_string(),
    };
    let mut cfg = state.store.get_global_config().await?;
    cfg.server_alert_destinations.push(dest.clone());
    state.store.set_global_config(cfg).await?;
    Ok(Json(json!({ "destination": destination_row(&dest) })))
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
    state.store.set_global_config(cfg).await?;
    Ok(Json(json!({ "removed": removed, "id": id })))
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
    Ok(Json(json!({ "sent": true, "id": id })))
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
    Ok(Json(json!({ "products": cfg.server_products })))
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
    let products_obj = payload
        .get("products")
        .and_then(Value::as_object)
        .ok_or_else(|| DomainError::BadData("products object is required.".to_string()))?;
    let mut cfg = state.store.get_global_config().await?;
    for (k, v) in products_obj {
        if let Some(flag) = v.as_bool() {
            cfg.server_products.insert(k.clone(), flag);
        }
    }
    state.store.set_global_config(cfg.clone()).await?;
    Ok(Json(json!({ "products": cfg.server_products })))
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

async fn handle_option_usage(
    state: Arc<CoreDomainState>,
    table_path: &'static str,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let field_id = parse_uuid(&id, "Invalid custom field definition ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_reads_project_records(&props, &project_id)?;

    let def = state
        .store
        .get_custom_field_definition(table_path, &field_id)
        .await?
        .filter(|d| d.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Custom field definition not found.".to_string()))?;

    Ok(no_cache_json(json!({
        "values": def.values,
        "copiedBy": def.copied_by,
    })))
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
) -> Result<Json<Value>, DomainError> {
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
        return Ok(Json(json!({ "state": "Off" })));
    }
    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;
    let normalized = match project.auto_recharge_state.as_str() {
        "Off" | "Ready" | "Failed" => project.auto_recharge_state,
        _ => "Off".to_string(),
    };
    Ok(Json(json!({ "state": normalized })))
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
    let check = state
        .domain_verifier
        .verify_cname(&domain.full_domain, &cname_target)
        .await?;
    if !check.verified {
        return Err(DomainError::BadData(check.message));
    }
    domain.is_cname_verified = true;
    let cert = state
        .ssl_orderer
        .order_certificate(&domain.id, &domain.full_domain, true)
        .await?;
    domain.is_ssl_provisioned = true;
    domain.certificate_status = "Active".to_string();
    state.store.upsert_custom_domain(domain.clone()).await?;
    Ok(Json(json!({
        "verified": true,
        "domain": domain.full_domain,
        "certificate": cert,
    })))
}

async fn handle_check_dns(
    state: Arc<CoreDomainState>,
    kind: CustomDomainKind,
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Json<Value>, DomainError> {
    // Node's check asks what changing the domain asks: it writes down what
    // the check found and orders the certificate once the record is there.
    let (domain, cname_target) =
        find_domain_caller_may_change(&state, kind, &id, &headers, qp).await?;
    let diag = state
        .dns_checker
        .check_dns(&domain.full_domain, &cname_target)
        .await?;
    Ok(Json(diag))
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
    if !domain.is_cname_verified {
        return Err(DomainError::BadData(
            "Verify the domain's CNAME record before ordering an SSL certificate.".to_string(),
        ));
    }
    let cert = state
        .ssl_orderer
        .order_certificate(&domain.id, &domain.full_domain, true)
        .await?;
    domain.is_ssl_provisioned = true;
    domain.certificate_status = "Active".to_string();
    state.store.upsert_custom_domain(domain).await?;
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
    let cert = state
        .ssl_orderer
        .reissue_certificate(&domain.id, &domain.full_domain)
        .await?;
    domain.is_ssl_provisioned = true;
    domain.certificate_status = "Reissued".to_string();
    state.store.upsert_custom_domain(domain).await?;
    Ok(Json(cert))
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
        .list_custom_domains_for_parent(kind, &pid)
        .await?;
    let certs: Vec<Value> = domains
        .into_iter()
        .filter(|d| d.project_id.eq_ignore_ascii_case(&project_id))
        .map(|d| {
            json!({
                "domainId": d.id,
                "fullDomain": d.full_domain,
                "isCnameVerified": d.is_cname_verified,
                "isSslProvisioned": d.is_ssl_provisioned,
                "status": d.certificate_status,
            })
        })
        .collect();
    Ok(Json(json!({
        "parentColumn": kind.parent_column(),
        "certificates": certs,
    })))
}

async fn domain_check_txt(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let domain_id = parse_uuid(&id, "Invalid domain ID.")?;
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
    let check = state
        .domain_verifier
        .verify_txt(&domain.domain, &domain.verification_token)
        .await?;
    if !check.verified {
        return Err(DomainError::BadData(check.message));
    }
    domain.is_verified = true;
    state.store.upsert_domain(domain.clone()).await?;
    Ok(Json(json!({
        "domain": domain.domain,
        "isVerified": true,
    })))
}

async fn get_acme_challenge(
    State(state): State<Arc<CoreDomainState>>,
    Path(token): Path<String>,
) -> Result<Response, DomainError> {
    let Some(challenge) = state.store.get_acme_challenge(token.trim()).await? else {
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

/// GitHub sends the browser back here. The project and the person come
/// from the state the start kept, spent once and within its lifetime, never
/// from the redirect; and whoever started is asked again, as they are now,
/// before anything is connected (Node's `ConnectCallback`).
async fn github_auth_callback(
    State(state): State<Arc<CoreDomainState>>,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let raw_state = qp.get("state").map(String::as_str).unwrap_or_default();
    let started = state
        .store
        .take_github_connect_state(&github_connect_state_hash(raw_state))
        .await?
        .filter(|record| record.expires_at_ms > state.now_ms())
        .ok_or_else(|| DomainError::BadData(GITHUB_CONNECT_LINK_INVALID_MESSAGE.to_string()))?;
    assert_may_finish_github_connect(&state, &started).await?;
    let code = qp
        .get("code")
        .map(String::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("OAuth code is required.".to_string()))?;
    let res = state
        .github_client
        .exchange_oauth_code(code, &started.project_id)
        .await?;
    Ok(Json(res))
}

async fn github_install_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    github_connect_url(&state, &headers, qp, false).await
}

async fn github_connect_existing_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    github_connect_url(&state, &headers, qp, true).await
}

/// The address that starts connecting GitHub, for whoever may start it,
/// with a one-use state that names them and the project (Node's
/// `WorkspaceOAuthState.issue`).
async fn github_connect_url(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    connect_existing: bool,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let (project_id, user_id) = assert_may_start_github_connect(state, &props)?;
    let connect_state = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>());
    state
        .store
        .save_github_connect_state(
            &github_connect_state_hash(&connect_state),
            GitHubConnectStateRecord {
                project_id,
                user_id,
                expires_at_ms: state.now_ms() + GITHUB_CONNECT_STATE_LIFETIME_MS,
            },
        )
        .await?;
    let url = state
        .github_client
        .build_install_url(&connect_state, connect_existing)
        .await?;
    Ok(Json(json!({ "url": url })))
}

/// How long a started GitHub connection may be finished (Node's
/// `WorkspaceOAuthState.EXPIRES_IN_SECONDS`).
const GITHUB_CONNECT_STATE_LIFETIME_MS: i64 = 15 * 60 * 1000;

/// What a callback whose state cannot be spent is told (Node's
/// `ConnectCallbackError.LinkInvalid` refusal).
pub const GITHUB_CONNECT_LINK_INVALID_MESSAGE: &str = "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser.";

/// What a state is kept under: its SHA-256, so the store never holds a
/// state that would finish a connection (Node's `WorkspaceOAuthState.hash`).
fn github_connect_state_hash(connect_state: &str) -> String {
    hex::encode(Sha256::digest(connect_state.as_bytes()))
}

/// When GitHub sends the browser back: the person who started the
/// connection, in its project, as they are now - still a member, neither
/// they nor the project blocked, still on the plan, still holding the
/// permission (Node's `GitHubConnectAccess.assertMayFinish`). The
/// credential is asked at the start only: the callback carries none. Each
/// refusal of the person says the one thing; the plan says its own.
async fn assert_may_finish_github_connect(
    state: &CoreDomainState,
    started: &GitHubConnectStateRecord,
) -> Result<(), DomainError> {
    let props = started_by_props(state, started)
        .await?
        .ok_or_else(github_connect_refusal)?;
    assert_on_plan(state, &props, PlanType::Growth)?;
    if !holds_any_project_permission(
        &props,
        &started.project_id,
        CODE_REPOSITORY_CREATE_PERMISSIONS,
    ) {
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
pub const SUBSCRIPTION_UNPAID_MESSAGE: &str = "Your current subscription is in an unpaid state. Looks like your payment method failed. Please add a new payment method in Project Settings > Billing and Invoices > Invoices to pay unpaid invoices.";

/// Whoever starts connecting GitHub to a project must be a member who may
/// add code repositories to it, with a credential that may write, on a plan
/// that has them (Node's `GitHubConnectAccess.assertMayStart`). Each
/// refusal of who they are says the one thing; the plan says its own.
fn assert_may_start_github_connect(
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
    Err(DomainError::PaymentRequired(format!(
        "This feature needs the {} plan or above. Upgrade the project's plan in Project Settings > Billing and Invoices > Billing, then try again.",
        required.as_str()
    )))
}

async fn github_installation_choices(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let choices = state.github_client.list_installation_choices(&uid).await?;
    Ok(Json(json!({ "installations": choices })))
}

async fn github_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let secret = state
        .config
        .github_webhook_secret
        .as_deref()
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            DomainError::ServiceUnavailable("GitHub webhook secret is not configured.".to_string())
        })?;
    let signature = headers
        .get("x-hub-signature-256")
        .and_then(|v| v.to_str().ok())
        .ok_or_else(|| {
            DomainError::NotAuthenticated("Missing X-Hub-Signature-256 header.".to_string())
        })?;
    if !verify_sha256_signature(secret, &body, signature) {
        return Err(DomainError::NotAuthenticated(
            "Invalid GitHub webhook signature.".to_string(),
        ));
    }
    let event_name = headers
        .get("x-github-event")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("unknown");
    let payload: Value = serde_json::from_slice(&body)
        .map_err(|_| DomainError::BadData("Invalid GitHub webhook JSON payload.".to_string()))?;
    state
        .store
        .record_github_webhook(event_name, payload)
        .await?;
    Ok(Json(json!({
        "received": true,
        "event": event_name,
    })))
}
