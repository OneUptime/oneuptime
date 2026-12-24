use super::*;
use crate::dashboards_integrations::{dashboard_pg_service, map_db_error};
use crate::file_response::attachment_response;
use crate::node_rows::{object_id, LIMIT_PER_PROJECT};
use crate::pg_store::{failed, id_of};
use crate::request_transport::is_https_request;
use crate::state::{
    verify_and_upgrade_master_password, AttachmentOwner, PlatformConfig, PlatformDomainState,
    StatusPageDomainRecord, StatusPageMasterPageImage, StatusPageMasterPageLink,
    StatusPageMasterPageRecord,
};
use crate::status_page_content;
use crate::status_page_subscribers;
use crate::{
    caller_reads_in_project, ip_allowlist_allows, limit_password_attempts, PlatformError,
    RequestHeaders,
};
use axum::body::Bytes;
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::Json;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_crypto::sign_hs256_jwt;
use ou_database_agent::rows::js_date_parse;
use ou_db_pg::typed_values::stored_url;
use ou_http_kit::request_host::{normalize_request_host, request_host};
use ou_security::{PublicDashboardRateLimit, PublicDashboardRateLimitBucket};
use serde_json::{json, Map, Value};
use sqlx::Row;
use std::sync::Arc;
use uuid::Uuid;

pub(super) async fn status_page_maintenance_item(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path((id_or_domain, maintenance_id)): Path<(String, String)>,
) -> Result<Response, PlatformError> {
    if state.store.pg_pool().is_some() {
        return status_page_content::maintenances(
            &state,
            &method,
            &headers,
            &id_or_domain,
            Some(&maintenance_id),
        )
        .await;
    }
    let page = resolve_readable_status_page(&state, &headers, &id_or_domain).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let item = content
        .scheduled_maintenances
        .iter()
        .find(|m| m.get("id").and_then(Value::as_str) == Some(maintenance_id.as_str()))
        .cloned()
        .ok_or_else(|| PlatformError::NotFound("Scheduled maintenance not found.".to_string()))?;
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_status_page_record_open_to_everyone(&page),
        &json!({ "scheduledMaintenance": item }),
    ))
}

pub(super) async fn load_subscribable_resources(
    state: &PlatformDomainState,
    page_id: &str,
) -> Result<Vec<Value>, PlatformError> {
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(page_id)) {
        let rows = sqlx::query(
            r#"SELECT r."_id",
                      r."displayName",
                      r."order",
                      g."_id" AS "groupId",
                      g."name" AS "groupName",
                      g."order" AS "groupOrder"
               FROM "StatusPageResource" r
               LEFT JOIN "Monitor" m
                 ON m."_id" = r."monitorId" AND m."deletedAt" IS NULL
               LEFT JOIN "StatusPageGroup" g
                 ON g."_id" = r."statusPageGroupId" AND g."deletedAt" IS NULL
               WHERE r."statusPageId" = $1
                 AND r."deletedAt" IS NULL
                 AND (r."monitorId" IS NULL OR COALESCE(m."isArchived", FALSE) = FALSE)
               ORDER BY r."order" ASC NULLS LAST, r."createdAt" ASC
               LIMIT $2"#,
        )
        .bind(page_uuid)
        .bind(i64::from(LIMIT_PER_PROJECT))
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let mut out = Vec::with_capacity(rows.len());
        for row in rows {
            let rid: Uuid = row.try_get("_id").map_err(failed)?;
            let display_name: Option<String> = row.try_get("displayName").map_err(failed)?;
            let order: Option<i32> = row.try_get("order").map_err(failed)?;
            let group_id: Option<Uuid> = row.try_get("groupId").map_err(failed)?;
            let mut item = Map::new();
            item.insert("_id".to_string(), json!(rid.to_string()));
            if let Some(name) = display_name {
                item.insert("displayName".to_string(), json!(name));
            }
            if let Some(ord) = order {
                item.insert("order".to_string(), json!(ord));
            }
            if let Some(gid) = group_id {
                let gname: Option<String> = row.try_get("groupName").map_err(failed)?;
                let gorder: Option<i32> = row.try_get("groupOrder").map_err(failed)?;
                item.insert(
                    "statusPageGroup".to_string(),
                    json!({
                        "_id": gid.to_string(),
                        "name": gname,
                        "order": gorder,
                    }),
                );
            }
            out.push(Value::Object(item));
        }
        return Ok(out);
    }
    let content = state.store.status_page_content(page_id).await?;
    Ok(content.resources)
}

pub(super) fn entity_array_response(items: Vec<Value>) -> Value {
    let count = items.len();
    json!({
        "data": items,
        "count": count,
        "limit": LIMIT_PER_PROJECT,
        "skip": 0,
    })
}

pub(super) async fn status_page_resources(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let items = load_subscribable_resources(&state, &page.id).await?;
    Ok(Json(entity_array_response(items)))
}

/// Token-authenticated resources list for the manage subscription page
/// (`POST /status-page/resources/:statusPageId/:subscriberId/:token`):
/// authenticates by subscriber manage token rather than page sign-in so
/// subscribers on private status pages can choose resources (#14445 Finding 5).
pub(super) async fn status_page_subscriber_resources(
    State(state): State<Arc<PlatformDomainState>>,
    Path((status_page_id, subscriber_id, token)): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    let _sub =
        status_page_subscribers::verify_subscriber_token(&state, &page.id, &subscriber_id, &token)
            .await?;
    let items = load_subscribable_resources(&state, &page.id).await?;
    let payload = entity_array_response(items);
    let mut headers = HeaderMap::new();
    insert_no_cache_headers(&mut headers);
    Ok((StatusCode::OK, headers, Json(payload)).into_response())
}

/// A date of the body as Node's `OneUptimeDate.fromString` reads it: with or without a time, in
/// UTC when it names no zone, or a `Date` on the wire. None when it is left out or empty.
pub(super) fn parse_uptime_date_param(
    raw: Option<&Value>,
) -> Result<Option<DateTime<Utc>>, PlatformError> {
    let Some(raw) = raw.filter(|raw| !raw.is_null() && raw.as_str() != Some("")) else {
        return Ok(None);
    };
    raw.as_str()
        .or_else(|| raw.get("value").and_then(Value::as_str))
        .and_then(js_date_parse)
        .and_then(DateTime::from_timestamp_millis)
        .map(Some)
        .ok_or_else(|| PlatformError::BadData("Invalid date format.".to_string()))
}

pub(super) async fn status_page_uptime(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    body: Bytes,
) -> Result<Json<Value>, PlatformError> {
    let parsed_body: Value = if body.iter().all(|b| b.is_ascii_whitespace()) {
        json!({})
    } else {
        serde_json::from_slice(&body)
            .map_err(|_| PlatformError::BadData("Request body must be valid JSON.".to_string()))?
    };
    let now = state.config.now();
    let end_date = parse_uptime_date_param(parsed_body.get("endDate"))?.unwrap_or(now);
    // Left out, it is 14 days ago; or, for an end before that, 14 days before the end.
    let two_weeks = Duration::days(14);
    let start_date = parse_uptime_date_param(parsed_body.get("startDate"))?.unwrap_or(
        if end_date > now - two_weeks {
            now - two_weeks
        } else {
            end_date - two_weeks
        },
    );
    if start_date > end_date {
        return Err(PlatformError::BadData(
            "Start date cannot be after end date".to_string(),
        ));
    }
    let whole_days = (end_date - start_date).num_days();
    if whole_days + 1 > 90 {
        return Err(PlatformError::BadData(
            "You can only get uptime for 90 days. Please select a date range within 90 days."
                .to_string(),
        ));
    }

    if state.store.pg_pool().is_some() {
        let payload =
            status_page_content::uptime(&state, &headers, &status_page_id, start_date, end_date)
                .await?;
        return Ok(Json(payload));
    }

    let page = resolve_readable_status_page(&state, &headers, &status_page_id).await?;
    let content = state.store.status_page_content(&page.id).await?;
    let resource_uptimes: Vec<Value> = content
        .resources
        .iter()
        .filter_map(|r| {
            let rid = r
                .get("id")
                .or_else(|| r.get("_id"))
                .and_then(Value::as_str)?;
            let name = r
                .get("displayName")
                .or_else(|| r.get("name"))
                .and_then(Value::as_str)
                .unwrap_or("");
            Some(json!({
                "statusPageResourceId": rid,
                "statusPageResourceName": name,
                "uptimePercent": content.uptime_percentage,
                "currentStatus": Value::Null,
                "isMonitored": true,
            }))
        })
        .collect();
    Ok(Json(json!({
        "statusPageResourceUptimes": resource_uptimes,
        "groupUptimes": [],
        "startDate": start_date.to_rfc3339_opts(SecondsFormat::Millis, true),
        "endDate": end_date.to_rfc3339_opts(SecondsFormat::Millis, true),
    })))
}

pub(super) async fn status_page_domain_lookup(
    State(state): State<Arc<PlatformDomainState>>,
    Json(body): Json<Value>,
) -> Result<Json<Value>, PlatformError> {
    let domain = body
        .get("domain")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| PlatformError::BadData("domain is required in request body".to_string()))?;

    let found = state.store.find_status_page(domain).await?;
    let Some(page) = found.filter(|p| {
        !p.is_archived
            && !p.is_project_blocked
            && p.domains
                .iter()
                .any(|d| d.full_domain.eq_ignore_ascii_case(domain) && d.is_cname_verified)
    }) else {
        return Err(PlatformError::BadData(
            "No status page found with this domain".to_string(),
        ));
    };
    Ok(Json(json!({ "statusPageId": page.id })))
}

/// Whether `hostname` (already normalized) is a primary application host where
/// tenant-controlled status page customizations must never cross the API
/// boundary (`StatusPageCustomizationAccess.isPrimaryStatusPageHost`).
pub fn is_primary_status_page_host(hostname: &str, configured_host: &str) -> bool {
    if matches!(hostname, "localhost" | "ingress") {
        return true;
    }
    let raw_configured = if configured_host.trim().is_empty() {
        "localhost"
    } else {
        configured_host
    };
    let Some(normalized_configured) = normalize_request_host(raw_configured) else {
        return true;
    };
    hostname == normalized_configured
}

pub(super) async fn can_serve_status_page_customizations(
    state: &PlatformDomainState,
    headers: &HeaderMap,
    status_page_id: &str,
) -> bool {
    if headers.get_all(header::HOST).iter().count() != 1 {
        return false;
    }
    let Some(host) = request_host(headers) else {
        return false;
    };
    if is_primary_status_page_host(&host, &state.config.host) {
        return false;
    }
    state
        .store
        .has_verified_status_page_custom_domain(status_page_id, &host)
        .await
        .unwrap_or(false)
}

pub(super) fn is_status_page_open_to_everyone(page: &StatusPageMasterPageRecord) -> bool {
    !page.is_archived
        && !page.is_project_blocked
        && page.is_public_status_page
        && page
            .ip_whitelist
            .as_deref()
            .is_none_or(|list| list.trim().is_empty())
        && !page.require_sso_for_login
        && !(page.enable_master_password && page.has_master_password)
}

pub(super) fn keep_owned_status_page_image<'a>(
    file_id: Option<&'a str>,
    file: Option<&'a StatusPageMasterPageImage>,
    project_id: &str,
) -> Option<(&'a str, &'a StatusPageMasterPageImage)> {
    let id = file_id.filter(|s| !s.is_empty())?;
    let img = file?;
    let owned = img
        .project_id
        .as_deref()
        .is_some_and(|owner| owner.eq_ignore_ascii_case(project_id));
    owned.then_some((id, img))
}

pub(super) fn serialize_master_page_link(link: &StatusPageMasterPageLink) -> Value {
    json!({
        "_id": link.id,
        "title": link.title,
        "link": { "_type": "URL", "value": link.link },
        "order": link.order,
    })
}

pub(super) fn opt_str_value(value: &Option<String>) -> Value {
    match value {
        Some(s) => Value::String(s.clone()),
        None => Value::Null,
    }
}

pub(super) fn build_master_page_payload(
    page: &StatusPageMasterPageRecord,
    allow_customizations: bool,
    include_image_files: bool,
    status_page_branding_active: bool,
) -> Value {
    let public_title = page
        .page_title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let trimmed = page.name.trim();
            (!trimmed.is_empty()).then_some(trimmed)
        })
        .map(str::to_string)
        .or_else(|| page.page_title.clone());

    let master_password_required =
        !page.is_public_status_page && page.enable_master_password && page.has_master_password;
    let magic_link_available = !page.is_public_status_page
        && !master_password_required
        && !page.require_sso_for_login
        && page.enable_magic_link_login;

    let requires_anonymous_compatible = page.is_public_status_page || master_password_required;
    let has_candidate_form = page.forms.iter().any(|form| {
        form.is_enabled
            && form.project_id.eq_ignore_ascii_case(&page.project_id)
            && !(requires_anonymous_compatible && form.require_sign_in)
    });
    let has_forms = has_candidate_form && page.project_on_forms_plan;

    let mut sp = Map::new();
    sp.insert("_id".to_string(), Value::String(page.id.clone()));
    sp.insert("slug".to_string(), opt_str_value(&page.slug));
    sp.insert(
        "logoAltText".to_string(),
        opt_str_value(&page.logo_alt_text),
    );
    sp.insert(
        "coverImageAltText".to_string(),
        opt_str_value(&page.cover_image_alt_text),
    );
    sp.insert("pageTitle".to_string(), opt_str_value(&public_title));
    sp.insert(
        "pageDescription".to_string(),
        opt_str_value(&page.page_description),
    );
    sp.insert(
        "copyrightText".to_string(),
        opt_str_value(&page.copyright_text),
    );
    // A4-T3-08 (`StatusPageAPI.ts:9801-9803`, `StatusPagePoweredBy.ts:21-33`):
    // enforce the Enterprise `status-page-branding` feature gate on read.
    sp.insert(
        "hidePoweredByOneUptimeBranding".to_string(),
        Value::Bool(page.hide_powered_by_oneuptime_branding && status_page_branding_active),
    );
    sp.insert(
        "enableEmailSubscribers".to_string(),
        Value::Bool(page.enable_email_subscribers),
    );
    sp.insert(
        "enableSlackSubscribers".to_string(),
        Value::Bool(page.enable_slack_subscribers),
    );
    sp.insert(
        "enableMicrosoftTeamsSubscribers".to_string(),
        Value::Bool(page.enable_microsoft_teams_subscribers),
    );
    sp.insert(
        "enableWebhookSubscribers".to_string(),
        Value::Bool(page.enable_webhook_subscribers),
    );
    sp.insert(
        "enableSmsSubscribers".to_string(),
        Value::Bool(page.enable_sms_subscribers),
    );
    sp.insert(
        "isPublicStatusPage".to_string(),
        Value::Bool(page.is_public_status_page),
    );
    sp.insert(
        "enableMasterPassword".to_string(),
        Value::Bool(master_password_required),
    );
    sp.insert(
        "allowSubscribersToChooseResources".to_string(),
        Value::Bool(page.allow_subscribers_to_choose_resources),
    );
    sp.insert(
        "allowSubscribersToChooseEventTypes".to_string(),
        Value::Bool(page.allow_subscribers_to_choose_event_types),
    );
    sp.insert(
        "limitSubscribersToPrivateUsers".to_string(),
        Value::Bool(page.limit_subscribers_to_private_users),
    );
    sp.insert(
        "requireSsoForLogin".to_string(),
        Value::Bool(page.require_sso_for_login),
    );
    sp.insert(
        "enableMagicLinkLogin".to_string(),
        Value::Bool(magic_link_available),
    );
    sp.insert(
        "showIncidentsOnStatusPage".to_string(),
        Value::Bool(page.show_incidents_on_status_page),
    );
    sp.insert(
        "showAnnouncementsOnStatusPage".to_string(),
        Value::Bool(page.show_announcements_on_status_page),
    );
    sp.insert(
        "showScheduledMaintenanceEventsOnStatusPage".to_string(),
        Value::Bool(page.show_scheduled_maintenance_events_on_status_page),
    );
    sp.insert(
        "showSubscriberPageOnStatusPage".to_string(),
        Value::Bool(page.show_subscriber_page_on_status_page),
    );
    sp.insert(
        "defaultLanguage".to_string(),
        opt_str_value(&page.default_language),
    );
    sp.insert(
        "enabledLanguages".to_string(),
        page.enabled_languages.clone().unwrap_or(Value::Null),
    );
    sp.insert("theme".to_string(), opt_str_value(&page.theme));
    sp.insert("visualTheme".to_string(), opt_str_value(&page.visual_theme));

    if allow_customizations {
        sp.insert("customCSS".to_string(), opt_str_value(&page.custom_css));
        sp.insert(
            "customJavaScript".to_string(),
            opt_str_value(&page.custom_javascript),
        );
        sp.insert("headerHTML".to_string(), opt_str_value(&page.header_html));
        sp.insert("footerHTML".to_string(), opt_str_value(&page.footer_html));
    }

    let mut response = Map::new();
    for (id_key, rel_key, url_key, route_segment, file_id, file) in [
        (
            "logoFileId",
            "logoFile",
            "logoUrl",
            "logo",
            page.logo_file_id.as_deref(),
            page.logo_file.as_ref(),
        ),
        (
            "darkThemeLogoFileId",
            "darkThemeLogoFile",
            "darkThemeLogoUrl",
            "dark-theme-logo",
            page.dark_theme_logo_file_id.as_deref(),
            page.dark_theme_logo_file.as_ref(),
        ),
        (
            "coverImageFileId",
            "coverImageFile",
            "coverImageUrl",
            "cover-image",
            page.cover_image_file_id.as_deref(),
            page.cover_image_file.as_ref(),
        ),
        (
            "faviconFileId",
            "faviconFile",
            "faviconUrl",
            "favicon",
            page.favicon_file_id.as_deref(),
            page.favicon_file.as_ref(),
        ),
    ] {
        if let Some((owned_id, img)) = keep_owned_status_page_image(file_id, file, &page.project_id)
        {
            sp.insert(id_key.to_string(), object_id(owned_id));
            if include_image_files {
                let mut file_obj = Map::new();
                file_obj.insert("_id".to_string(), Value::String(img.id.clone()));
                file_obj.insert("name".to_string(), Value::String(img.name.clone()));
                file_obj.insert("fileType".to_string(), Value::String(img.file_type.clone()));
                if let Some(bytes) = &img.bytes {
                    file_obj.insert(
                        "file".to_string(),
                        json!({
                            "_type": "Buffer",
                            "value": {
                                "type": "Buffer",
                                "data": bytes,
                            }
                        }),
                    );
                }
                sp.insert(rel_key.to_string(), Value::Object(file_obj));
            } else {
                response.insert(
                    url_key.to_string(),
                    Value::String(format!("/status-page-api/{route_segment}/{}", page.id)),
                );
            }
        }
    }

    let footer_links: Vec<Value> = page
        .footer_links
        .iter()
        .map(serialize_master_page_link)
        .collect();
    let header_links: Vec<Value> = page
        .header_links
        .iter()
        .map(serialize_master_page_link)
        .collect();

    response.insert("statusPage".to_string(), Value::Object(sp));
    response.insert("footerLinks".to_string(), Value::Array(footer_links));
    response.insert("headerLinks".to_string(), Value::Array(header_links));
    response.insert("hasEnabledSSO".to_string(), json!(page.has_enabled_sso));
    response.insert("hasForms".to_string(), Value::Bool(has_forms));
    response.insert(
        "allowStatusPageCustomizations".to_string(),
        Value::Bool(allow_customizations),
    );
    Value::Object(response)
}

pub(super) async fn status_page_master_page(
    State(state): State<Arc<PlatformDomainState>>,
    method: Method,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
) -> Result<Response, PlatformError> {
    if !is_uuid(&status_page_id) {
        return Err(PlatformError::BadData(format!(
            "Invalid ID format: \"{status_page_id}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\")."
        )));
    }
    let include_image_files = method != Method::GET;
    let allow_customizations =
        can_serve_status_page_customizations(&state, &headers, &status_page_id).await;
    let Some(page) = state
        .store
        .get_status_page_master_page(&status_page_id, allow_customizations, include_image_files)
        .await?
    else {
        return Err(PlatformError::BadData(STATUS_PAGE_NOT_FOUND.to_string()));
    };
    if page.is_archived || page.is_project_blocked {
        return Err(PlatformError::BadData(STATUS_PAGE_NOT_FOUND.to_string()));
    }
    let is_open_to_everyone = is_status_page_open_to_everyone(&page);
    let payload = build_master_page_payload(
        &page,
        allow_customizations,
        include_image_files,
        state.is_status_page_branding_active(),
    );
    Ok(status_page_content::status_page_json(
        &method,
        &headers,
        is_open_to_everyone,
        &payload,
    ))
}

pub(super) async fn status_page_master_password(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(status_page_id): Path<String>,
    Json(body): Json<Value>,
) -> Result<Response, PlatformError> {
    limit_password_attempts(
        &state,
        &headers,
        PublicDashboardRateLimitBucket::StatusPageMasterPassword,
        &PublicDashboardRateLimit::resolve_status_page_key(Some(&status_page_id)),
    )
    .await?;
    let supplied = body
        .get("password")
        .and_then(Value::as_str)
        .filter(|password| !password.is_empty())
        .ok_or_else(|| PlatformError::BadData("Master password is required.".to_string()))?;
    let page = resolve_status_page(&state, &status_page_id).await?;
    if !ip_allowlist_allows(&page.ip_allowlist, headers.client_ip()) {
        return Err(PlatformError::Forbidden(match headers.client_ip() {
            Some(ip) => {
                format!("Your IP address {ip} is blocked from accessing this status page.")
            }
            None => "Unable to verify IP address for status page access.".to_string(),
        }));
    }
    if page.is_public {
        return Err(PlatformError::BadData(
            "This status page is already visible to everyone.".to_string(),
        ));
    }
    let stored = page.master_password.as_ref().ok_or_else(|| {
        PlatformError::BadData(
            "Master password has not been configured for this status page.".to_string(),
        )
    })?;
    // `verifyHashedColumnValue`: the password against its hash and salt,
    // under the installation's encryption secret or the one before it. If it
    // matched under `previous_encryption_secret` or uses legacy/non-default
    // hash parameters (`password_needs_upgrade`), rehash and persist in-place.
    let Some(maybe_upgraded) = verify_and_upgrade_master_password(supplied, stored, &state.config)
    else {
        return Err(PlatformError::BadData(MASTER_PASSWORD_INVALID.to_string()));
    };
    if let Some(upgraded) = maybe_upgraded {
        if let Err(err) = state
            .store
            .update_status_page_master_password(&page.id, upgraded)
            .await
        {
            tracing::warn!(
                status_page_id = %page.id,
                error = %err,
                "Failed to persist upgraded status page master password hash."
            );
        }
    }
    let claims = MasterPasswordClaims {
        status_page_id: page.id.clone(),
        kind: MASTER_PASSWORD_COOKIE.to_string(),
        exp: state.config.now().timestamp() + MASTER_PASSWORD_COOKIE_MAX_AGE_SECS,
    };
    if state.config.token_signing_key.trim().is_empty() {
        return Err(PlatformError::Internal(
            "Token signing key is not configured.".to_string(),
        ));
    }
    // Signed with the installation's token key, as Node's
    // `JSONWebToken.signJsonPayload` signs it, so either release reads it.
    let token = sign_hs256_jwt(&claims, &state.config.token_signing_key).map_err(|err| {
        PlatformError::Internal(format!("Failed to sign master password token: {err}"))
    })?;
    // `CookieUtil.setCookie`: Secure whenever the browser is talking to
    // OneUptime over HTTPS (`RequestTransport.isHttps`), never over plain HTTP.
    let secure = if is_https_request(&headers, &state.config) {
        "; Secure"
    } else {
        ""
    };
    let cookie = format!(
        "{}={token}; Max-Age={MASTER_PASSWORD_COOKIE_MAX_AGE_SECS}; Path=/; HttpOnly; SameSite=Lax{secure}",
        master_password_cookie_name(&page.id)
    );
    let cookie =
        HeaderValue::from_str(&cookie).map_err(|err| PlatformError::Internal(err.to_string()))?;
    Ok(([(header::SET_COOKIE, cookie)], Json(json!({}))).into_response())
}

pub(super) async fn status_page_sso(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(&page.id)) {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description", "signOnURL"
               FROM "StatusPageSSO"
               WHERE "statusPageId" = $1
                 AND "isEnabled" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT $2"#,
        )
        .bind(page_uuid)
        .bind(i64::from(LIMIT_PER_PROJECT))
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id: Uuid = row.try_get("_id")?;
                let name: Option<String> = row.try_get("name")?;
                let description: Option<String> = row.try_get("description")?;
                let sign_on_url: Option<String> = row.try_get("signOnURL")?;
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(id.to_string()));
                if let Some(n) = name {
                    obj.insert("name".to_string(), json!(n));
                }
                if let Some(d) = description {
                    obj.insert("description".to_string(), json!(d));
                }
                if let Some(url) = sign_on_url {
                    obj.insert(
                        "signOnURL".to_string(),
                        json!({ "_type": "URL", "value": stored_url(&url) }),
                    );
                }
                Ok(Value::Object(obj))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        return Ok(Json(entity_array_response(items)));
    }
    Ok(Json(entity_array_response(page.sso_providers)))
}

pub(super) async fn status_page_oidc(
    State(state): State<Arc<PlatformDomainState>>,
    Path(status_page_id): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let page = resolve_status_page(&state, &status_page_id).await?;
    if let (Some(pool), Some(page_uuid)) = (state.store.pg_pool(), id_of(&page.id)) {
        let rows = sqlx::query(
            r#"SELECT "_id", "name", "description"
               FROM "StatusPageOIDC"
               WHERE "statusPageId" = $1
                 AND "isEnabled" = TRUE
                 AND "deletedAt" IS NULL
               ORDER BY "name" ASC
               LIMIT $2"#,
        )
        .bind(page_uuid)
        .bind(i64::from(LIMIT_PER_PROJECT))
        .fetch_all(pool)
        .await
        .map_err(failed)?;
        let items: Vec<Value> = rows
            .into_iter()
            .map(|row| -> Result<Value, sqlx::Error> {
                let id: Uuid = row.try_get("_id")?;
                let name: Option<String> = row.try_get("name")?;
                let description: Option<String> = row.try_get("description")?;
                let mut obj = Map::new();
                obj.insert("_id".to_string(), json!(id.to_string()));
                if let Some(n) = name {
                    obj.insert("name".to_string(), json!(n));
                }
                if let Some(d) = description {
                    obj.insert("description".to_string(), json!(d));
                }
                Ok(Value::Object(obj))
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(failed)?;
        return Ok(Json(entity_array_response(items)));
    }
    Ok(Json(entity_array_response(page.oidc_providers)))
}

/// `StatusPageAPI`'s CNAME check, which the domain sweep reads as proof that
/// a domain points here: it passes only the token issued for the domain the
/// request was sent to, the Host header compared as sent.
pub(super) async fn status_page_cname_verification(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(token): Path<String>,
) -> Result<Json<Value>, PlatformError> {
    let host = headers
        .get(header::HOST)
        .and_then(|host| host.to_str().ok())
        .ok_or_else(|| PlatformError::BadData("Host not found".to_string()))?;
    state
        .store
        .find_status_page(host)
        .await?
        .filter(|page| {
            page.domains.iter().any(|domain| {
                domain.full_domain == host && domain.cname_verification_token == token
            })
        })
        .map(|_| Json(json!({})))
        .ok_or_else(|| PlatformError::BadData(CNAME_TOKEN_INVALID.to_string()))
}

/// What somebody who may not edit a record is told when they answer the people following its
/// request (`FormFollowUp.getRecordForChange`).
pub(super) const MAY_NOT_EDIT_FOLLOWED_RECORD: &str = "Only people who may edit this record can reply to the people following its request, or change who follows it.";

/// Node's answer to a CNAME token that is not the domain's
/// (`FORM_CUSTOM_DOMAIN_TOKEN_MESSAGE`, and `StatusPageAPI`'s own).
pub(super) const CNAME_TOKEN_INVALID: &str = "Invalid token.";

/// `StatusPageAPI`'s ACME HTTP-01 answer: the challenge kept for the token,
/// whichever host asks, as text (`Response.sendTextResponse`).
pub(super) async fn status_page_acme_challenge(
    State(state): State<Arc<PlatformDomainState>>,
    Path(token): Path<String>,
) -> Result<Response, PlatformError> {
    let challenge = state
        .store
        .find_acme_challenge(&token)
        .await?
        .ok_or_else(|| PlatformError::NotFound("Challenge not found".to_string()))?;
    Ok((
        StatusCode::OK,
        [
            (
                header::CONTENT_TYPE,
                HeaderValue::from_static("text/plain; charset=utf-8"),
            ),
            (
                header::X_CONTENT_TYPE_OPTIONS,
                HeaderValue::from_static("nosniff"),
            ),
        ],
        challenge,
    )
        .into_response())
}

/// Legacy `GET /api/status-page-subscriber/unsubscribe/{id}`
/// (`StatusPageSubscriberAPI`): never changes the subscriber and never
/// names its token. A subscriber that is there is sent to its page's own
/// unsubscribe page, `{status page URL}/unsubscribe/{id}`; any other link is
/// out of date, answered with a static page.
pub(super) async fn legacy_status_page_unsubscribe(
    State(state): State<Arc<PlatformDomainState>>,
    Path(subscriber_id): Path<String>,
) -> Result<Response, PlatformError> {
    let subscriber = if is_uuid(&subscriber_id) {
        state.store.get_subscriber(&subscriber_id).await?
    } else {
        None
    };
    let mut headers = HeaderMap::new();
    insert_no_cache_headers(&mut headers);
    let Some(subscriber) = subscriber else {
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        );
        return Ok((
            StatusCode::NOT_FOUND,
            headers,
            OUT_OF_DATE_UNSUBSCRIBE_LINK_HTML,
        )
            .into_response());
    };
    // The page's address is worked out from its domains alone, as Node's
    // `getStatusPageURL` does: a page deleted since still sends its reader
    // to the page's own address.
    let domains = state
        .store
        .find_status_page_domains(&subscriber.status_page_id)
        .await?;
    let target = format!(
        "{}/unsubscribe/{}",
        status_page_url(&state.config, &subscriber.status_page_id, &domains).trim_end_matches('/'),
        subscriber.id.to_lowercase()
    );
    // An encoded URL is visible ASCII only: always a header value.
    let location =
        HeaderValue::from_str(&encode_url(&target)).unwrap_or(HeaderValue::from_static("/"));
    headers.insert(header::LOCATION, location);
    Ok((StatusCode::FOUND, headers).into_response())
}

/// A URL as Express writes it into a `Location` header (the `encodeurl`
/// package): every character outside the URL's own set, and a `%` that
/// starts no escape, percent-encoded as UTF-8; escapes already there kept.
pub fn encode_url(url: &str) -> String {
    let bytes = url.as_bytes();
    let mut out = String::with_capacity(url.len());
    for (index, character) in url.char_indices() {
        let kept = match character {
            '%' => bytes
                .get(index + 1..index + 3)
                .is_some_and(|digits| digits.iter().all(u8::is_ascii_hexdigit)),
            '!' | '#'..=';' | '=' | '?'..='_' | 'a'..='z' | '|' | '~' => true,
            _ => false,
        };
        if kept {
            out.push(character);
        } else {
            let mut buffer = [0u8; 4];
            for byte in character.encode_utf8(&mut buffer).bytes() {
                out.push_str(&format!("%{byte:02X}"));
            }
        }
    }
    out
}

/// `ObjectID.isValidUUID`: 8-4-4-4-12 hex digits, either case.
pub(crate) fn is_uuid(value: &str) -> bool {
    let groups: Vec<&str> = value.split('-').collect();
    groups.len() == 5
        && groups.iter().zip([8, 4, 4, 4, 12]).all(|(group, length)| {
            group.len() == length && group.bytes().all(|b| b.is_ascii_hexdigit())
        })
}

/// Node's `Response.setNoCacheHeaders`.
pub(crate) fn insert_no_cache_headers(headers: &mut HeaderMap) {
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    headers.insert(header::PRAGMA, HeaderValue::from_static("no-cache"));
    headers.insert(header::EXPIRES, HeaderValue::from_static("0"));
}

/// The domain a status page or a form is linked by, if any (`UsableCustomDomain.pick`):
/// one whose certificate is in, else one with its own certificate whose name
/// points here, else - where this server orders no certificates itself -
/// one whose name points here.
pub fn usable_custom_domain(
    domains: &[StatusPageDomainRecord],
    issues_free_certificates: bool,
) -> Option<&StatusPageDomainRecord> {
    let named: Vec<&StatusPageDomainRecord> = domains
        .iter()
        .filter(|domain| !domain.full_domain.is_empty())
        .collect();
    named
        .iter()
        .find(|domain| domain.is_ssl_provisioned)
        .or_else(|| {
            named
                .iter()
                .find(|domain| domain.is_custom_certificate && domain.is_cname_verified)
        })
        .or_else(|| {
            (!issues_free_certificates)
                .then(|| named.iter().find(|domain| domain.is_cname_verified))
                .flatten()
        })
        .copied()
}

/// The address a status page or a form is reached at (`UsableCustomDomain.getAddress`):
/// its usable custom domain - over HTTPS when it has a certificate, else as
/// the installation is served - or `path` on the installation's own.
pub(super) fn public_address(
    config: &PlatformConfig,
    domains: &[StatusPageDomainRecord],
    path: &str,
) -> String {
    let protocol = if config.http_protocol.eq_ignore_ascii_case("https") {
        "https://"
    } else {
        "http://"
    };
    match usable_custom_domain(domains, config.issues_free_custom_domain_certificates) {
        Some(domain) => {
            let protocol = if domain.is_ssl_provisioned || domain.is_custom_certificate {
                "https://"
            } else {
                protocol
            };
            format!("{protocol}{}", domain.full_domain)
        }
        None => format!("{protocol}{}{path}", config.host),
    }
}

/// The address a status page is reached at (`StatusPageService.getStatusPageURL`).
pub fn status_page_url(
    config: &PlatformConfig,
    status_page_id: &str,
    domains: &[StatusPageDomainRecord],
) -> String {
    public_address(config, domains, &format!("/status-page/{status_page_id}"))
}

/// `GET /status-page-announcement/attachment/{projectId}/{announcementId}/{fileId}`
/// (`StatusPageAnnouncementAPI.getAttachment`): a file of an announcement
/// the caller can read, uploaded in its project.
pub(super) async fn announcement_attachment(
    State(state): State<Arc<PlatformDomainState>>,
    headers: RequestHeaders,
    Path(ids): Path<(String, String, String)>,
) -> Result<Response, PlatformError> {
    record_attachment(
        &state,
        &headers,
        ids,
        AttachmentOwner::StatusPageAnnouncement,
        "StatusPageAnnouncement",
    )
    .await
}

/// A file of a record the caller reads in `project_id`, uploaded in that
/// project; one they cannot read is not there (Node's project attachment routes).
pub(super) async fn record_attachment(
    state: &PlatformDomainState,
    headers: &RequestHeaders,
    (project_id, holder_id, file_id): (String, String, String),
    owner: AttachmentOwner,
    table: &str,
) -> Result<Response, PlatformError> {
    // The caller is told apart first (`UserMiddleware`), which refuses a
    // project ID that is not one.
    if !caller_reads_in_project(headers, &project_id, table)? {
        return Err(attachment_not_found());
    }
    if !is_uuid(&holder_id) || !is_uuid(&file_id) {
        return Err(attachment_not_found());
    }
    // On PostgreSQL, enforce row-level, parent-label (`ScheduledMaintenance`
    // `@AccessControlColumn("labels")`), and `@OwnedThrough` RBAC through the
    // caller's `PgService` (matching Node's `this.service.findOneBy({ props })`).
    if let Some(pool) = state.store.pg_pool() {
        let holder_uuid = Uuid::parse_str(&holder_id).map_err(|_| attachment_not_found())?;
        let table_desc = ou_db_pg::find_table(table).ok_or_else(attachment_not_found)?;
        let service = state
            .hooked_service
            .clone()
            .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, state)));
        let props = headers.props()?;
        let mut select = Map::new();
        select.insert("_id".to_string(), json!(true));
        select.insert("projectId".to_string(), json!(true));
        let authorized = match service
            .find_one_by_id(table_desc, holder_uuid, Some(&select), props)
            .await
        {
            Ok(Some(row)) => row
                .get("projectId")
                .and_then(Value::as_str)
                .is_some_and(|pid| pid.eq_ignore_ascii_case(&project_id)),
            Ok(None) | Err(ou_db_pg::DbError::NotAuthorized(_)) => false,
            Err(err) => return Err(map_db_error(err)),
        };
        if !authorized {
            return Err(attachment_not_found());
        }
    }
    let holder = state
        .store
        .find_attachment_holder(owner, &holder_id)
        .await?
        .filter(|holder| holder.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(attachment_not_found)?;
    let file = project_attachment(state, &holder, &file_id, &holder.project_id)
        .await?
        .ok_or_else(attachment_not_found)?;
    Ok(attachment_response(&file, headers))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pg_store::PgPlatformStore;
    use crate::state::PlatformConfig;
    use axum::http::{HeaderMap, HeaderValue};

    #[tokio::test]
    async fn status_page_sso_oidc_and_cname_verification_work_against_live_pg(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let page_id = Uuid::new_v4();
        let sso_id = Uuid::new_v4();
        let oidc_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "createdAt", "updatedAt")
               VALUES ($1, 1, 'SSO OIDC Test', $2, NOW(), NOW())"#,
        )
        .bind(project_id)
        .bind(format!("sp-sso-{}", project_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPage"
                 ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, 'Corp Status', $3, true, NOW(), NOW())"#,
        )
        .bind(page_id)
        .bind(project_id)
        .bind(format!("corp-sp-{}", page_id.simple()))
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageSSO"
                 ("_id", "version", "projectId", "statusPageId", "name", "description", "signatureMethod", "digestMethod", "signOnURL", "issuerURL", "publicCertificate", "isEnabled", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Okta SAML', 'Corp SAML', 'sha256', 'sha256', 'https://idp.example.test/sso', 'https://idp.example.test', 'CERT', true, NOW(), NOW())"#,
        )
        .bind(sso_id)
        .bind(project_id)
        .bind(page_id)
        .execute(&pool)
        .await?;

        sqlx::query(
            r#"INSERT INTO "StatusPageOIDC"
                 ("_id", "version", "projectId", "statusPageId", "name", "description", "clientId", "clientSecret", "issuerURL", "discoveryURL", "scopes", "emailClaimName", "isEnabled", "createdAt", "updatedAt")
               VALUES ($1, 1, $2, $3, 'Auth0 OIDC', 'Corp OIDC', 'cid', 'csec', 'https://auth.example.test', 'https://auth.example.test/.well-known', 'openid email', 'email', true, NOW(), NOW())"#,
        )
        .bind(oidc_id)
        .bind(project_id)
        .bind(page_id)
        .execute(&pool)
        .await?;

        let cfg = PlatformConfig::default();
        let pg_store = Arc::new(PgPlatformStore::new(pool.clone(), &cfg));
        let in_mem = PlatformDomainState::in_memory();
        let state = Arc::new(PlatformDomainState::with_components(
            cfg,
            pg_store,
            in_mem.data_source_executor.clone(),
            in_mem.oauth_provider.clone(),
            in_mem.health_probe.clone(),
        ));

        let sso = status_page_sso(State(Arc::clone(&state)), Path(page_id.to_string())).await?;
        assert_eq!(sso.0["data"].as_array().map(Vec::len), Some(1));
        assert_eq!(sso.0["data"][0]["name"], json!("Okta SAML"));

        let oidc = status_page_oidc(State(Arc::clone(&state)), Path(page_id.to_string())).await?;
        assert_eq!(oidc.0["data"].as_array().map(Vec::len), Some(1));
        assert_eq!(oidc.0["data"][0]["name"], json!("Auth0 OIDC"));

        // CNAME verification missing Host -> 400
        assert!(status_page_cname_verification(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path("tok".into()),
        )
        .await
        .is_err());

        // CNAME verification with unknown Host -> error
        let mut h = HeaderMap::new();
        h.insert(
            header::HOST,
            HeaderValue::from_static("unknown.example.test"),
        );
        assert!(status_page_cname_verification(
            State(Arc::clone(&state)),
            RequestHeaders::anonymous(h),
            Path("tok".into()),
        )
        .await
        .is_err());

        // Announcement attachment without caller permission -> 404
        let att_err = announcement_attachment(
            State(state),
            RequestHeaders::anonymous(HeaderMap::new()),
            Path((
                project_id.to_string(),
                Uuid::new_v4().to_string(),
                Uuid::new_v4().to_string(),
            )),
        )
        .await;
        assert!(att_err.is_err());
        Ok(())
    }
}
