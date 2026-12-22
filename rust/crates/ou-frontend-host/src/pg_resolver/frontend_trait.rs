//! `FrontendDomainResolver` implementation for [`super::PgFrontendResolver`].

use super::*;

#[async_trait]
impl FrontendDomainResolver for PgFrontendResolver {
    async fn resolve_custom_domain(&self, raw_host: &str) -> Option<CustomDomainKind> {
        let name = custom_domain_name(raw_host);
        if name.is_empty() {
            return None;
        }
        // A dashboard's domain opens its dashboard whether or not it is verified.
        match self.domains.rows(DomainKind::Dashboard, &name).await {
            Ok(rows) => {
                if let Some(row) = rows.first() {
                    let dashboard_id = row.page_id.to_string();
                    return Some(CustomDomainKind::DashboardDomain { dashboard_id });
                }
            }
            Err(error) => {
                tracing::error!(%error, "Error checking if domain is a dashboard domain.");
                return None;
            }
        }
        // `isFormDomain` never fails: a read that fails says no.
        if is_valid_domain(&name)
            && self
                .domains
                .rows(DomainKind::Form, &name)
                .await
                .is_ok_and(|rows| !rows.is_empty())
        {
            return Some(CustomDomainKind::FormDomain);
        }
        match self.domains.rows(DomainKind::StatusPage, &name).await {
            Ok(rows) => on_verified_domain(&rows)
                .map(|status_page_id| CustomDomainKind::StatusPage { status_page_id }),
            Err(error) => {
                tracing::debug!(%error, "The status page domain lookup failed.");
                None
            }
        }
    }

    async fn resolve_status_page(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<StatusPageDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.status_page_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(StatusPageDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting status page data.");
                return None;
            }
        };
        let id = if is_preview_path {
            asked.to_string()
        } else {
            seo.id
        };
        let host = (!is_preview_path).then(|| asked.to_string());
        let (lang, dir) = status_page_language_head(seo.default_language.as_deref());
        Some(StatusPageDocumentMeta {
            bootstrap: host
                .as_deref()
                .and_then(|host| StatusPageBootstrap::for_page(&id, host, seo.is_open_to_everyone)),
            id,
            title: non_empty(Some(seo.title))
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_TITLE.to_string()),
            description: non_empty(seo.description)
                .unwrap_or_else(|| DEFAULT_STATUS_PAGE_DESCRIPTION.to_string()),
            favicon_url: status_page_favicon_url(asked),
            allow_search_engine_indexing: is_search_engine_indexing_allowed(
                is_preview_path,
                seo.indexing_flag,
            ),
            theme: public_page_theme_setting(seo.theme.as_deref()).to_string(),
            visual_theme: status_page_style_setting(seo.visual_theme.as_deref()).to_string(),
            lang,
            dir: dir.to_string(),
            has_custom_code: seo.has_custom_code,
            custom_code_classes: seo.custom_code_classes,
            host,
            is_open_to_everyone: seo.is_open_to_everyone,
            is_archived_or_missing: false,
        })
    }

    async fn resolve_public_dashboard(
        &self,
        id_or_host: &str,
        is_preview_path: bool,
    ) -> Option<PublicDashboardDocumentMeta> {
        let asked = id_or_host;
        if asked.is_empty() {
            return None;
        }
        let seo = match self.dashboard_seo(asked).await {
            Ok(Some(seo)) => seo,
            Ok(None) => return Some(PublicDashboardDocumentMeta::not_found()),
            Err(error) => {
                tracing::error!(%error, "Error getting public dashboard data.");
                return None;
            }
        };
        Some(PublicDashboardDocumentMeta {
            id: if is_preview_path {
                asked.to_string()
            } else {
                seo.id
            },
            title: seo.title,
            description: seo.description,
            // `getDashboardThemeHead(null)` follows the device.
            theme: seo.theme.unwrap_or("system").to_string(),
            is_private_or_missing: false,
        })
    }

    async fn form_name_on_custom_domain(
        &self,
        hostname: &str,
        client_ip: Option<&str>,
    ) -> Option<String> {
        self.form_name(hostname, client_ip)
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "Could not read the form of a custom domain.");
                None
            })
    }

    async fn can_serve_status_page_customizations(
        &self,
        raw_host: &str,
        status_page_id: &str,
    ) -> bool {
        let Some(host) = normalize_request_host(raw_host) else {
            return false;
        };
        if is_primary_status_page_host(&host, &self.settings.host) || !is_uuid(status_page_id) {
            return false;
        }
        // The page's own domain, its CNAME and its domain verified; a read that fails says no.
        let asked = status_page_id.to_ascii_lowercase();
        let rows = self.domains.rows(DomainKind::StatusPage, &host).await;
        rows.unwrap_or_default().iter().any(|row| {
            row.is_cname_verified && row.is_domain_verified && row.page_id.to_string() == asked
        })
    }

    async fn needs_first_account_setup(&self) -> bool {
        if self.settings.billing_enabled || self.has_had_an_account.load(Ordering::Relaxed) {
            return false;
        }
        match sqlx::query_scalar::<_, bool>(AWAITING_FIRST_ACCOUNT)
            .fetch_one(&self.pool)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.has_had_an_account.store(true, Ordering::Relaxed);
                false
            }
            Err(error) => {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            }
        }
    }

    async fn read_session(&self, headers: &HeaderMap) -> Result<RequestSession, SessionReadError> {
        let Some(token) = request_access_token(headers) else {
            return Ok(RequestSession::None);
        };
        let claims = match self.auth.resolve_user_session(token).await {
            Ok(claims) => claims,
            Err(DbError::NotAuthenticated(message)) if message == INVALID_TOKEN_MESSAGE => {
                return Ok(RequestSession::Invalid);
            }
            Err(error) => return Err(session_read_error(&error)),
        };
        // A blocked person's session is what their token says (`{ kind: "blocked" }`): the
        // server is not asked whether they are a master admin still. Whether they are blocked
        // was read with the session, and is kept with it.
        let is_blocked = self.auth.is_user_blocked(&claims.user_id).await;
        let is_master_admin = if matches!(is_blocked, Ok(true)) {
            let now_ms = chrono::Utc::now().timestamp_millis();
            decode_session_token(token, self.auth.signing_key(), now_ms)
                .map_or(claims.is_master_admin, |token| token.is_master_admin)
        } else {
            claims.is_master_admin
        };
        Ok(RequestSession::Signed { is_master_admin })
    }

    async fn load_status_page_rss_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Option<StatusPageRssFeedData> {
        if id_or_host.is_empty() {
            return None;
        }
        match self
            .rss_data_inner(id_or_host, is_preview, headers, client_ip)
            .await
        {
            Ok(data) => data,
            Err(error) => {
                tracing::error!(%error, "Error loading status page RSS feed data.");
                None
            }
        }
    }

    async fn load_status_page_maintenance_calendar_data(
        &self,
        id_or_host: &str,
        is_preview: bool,
        event_id: Option<&str>,
        headers: &HeaderMap,
        client_ip: Option<IpAddr>,
    ) -> Option<StatusPageMaintenanceFeedData> {
        if id_or_host.is_empty() {
            return None;
        }
        match self
            .maintenance_calendar_data_inner(id_or_host, is_preview, event_id, headers, client_ip)
            .await
        {
            Ok(data) => data,
            Err(error) => {
                tracing::error!(%error, "Error loading status page maintenance calendar data.");
                None
            }
        }
    }
}

/// Extracts and percent-decodes the named cookie value from `Cookie` headers.
fn extract_cookie_value(headers: &HeaderMap, cookie_name: &str) -> Option<String> {
    let raw = headers
        .get_all(header::COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .flat_map(|cookies| cookies.split(';'))
        .filter_map(|cookie| cookie.trim().split_once('='))
        .find(|(name, value)| *name == cookie_name && !value.is_empty())
        .map(|(_, value)| value)?;
    let decoded = percent_decode_str(raw).decode_utf8_lossy().into_owned();
    (!decoded.is_empty()).then_some(decoded)
}

/// Verifies a status page private user / SSO session cookie (`user-token-{statusPageId}`),
/// mirroring `StatusPageService.findSignedInSession` + `JSONWebToken.isFor(StatusPageSession)`.
pub(super) fn verify_status_page_session_cookie(
    headers: &HeaderMap,
    status_page_id: Uuid,
    signing_key: &str,
    now_ms: i64,
) -> Option<(Uuid, Uuid)> {
    let cookie_name = format!("user-token-{status_page_id}");
    let token = extract_cookie_value(headers, &cookie_name)?;
    let claims = verify_claims(&token, signing_key, now_ms).ok()?;

    let claimed_page = object_id_text(claims.get("statusPageId"));
    let claimed_session = object_id_text(claims.get("sessionId"));
    let claimed_user = object_id_text(claims.get("userId"));
    if claimed_page.is_empty() {
        return None;
    }

    match claims.get("purpose") {
        Some(Value::String(p)) if p == STATUS_PAGE_SESSION_PURPOSE => {}
        None if !claimed_session.is_empty() => {}
        _ => return None,
    }

    let token_page_id = Uuid::parse_str(&claimed_page).ok()?;
    if token_page_id != status_page_id {
        return None;
    }
    let session_id = Uuid::parse_str(&claimed_session).ok()?;
    let user_id = Uuid::parse_str(&claimed_user).ok()?;
    Some((session_id, user_id))
}

/// Verifies a status page master-password cookie (`status-page-master-password-{statusPageId}`),
/// mirroring `StatusPageService.hasValidMasterPasswordCookie`.
pub(super) fn verify_master_password_cookie(
    headers: &HeaderMap,
    status_page_id: Uuid,
    signing_key: &str,
    now_ms: i64,
) -> bool {
    let cookie_name = format!("{STATUS_PAGE_MASTER_PASSWORD_COOKIE_PREFIX}{status_page_id}");
    let Some(token) = extract_cookie_value(headers, &cookie_name) else {
        return false;
    };
    let Ok(claims) = verify_claims(&token, signing_key, now_ms) else {
        return false;
    };
    let claimed_page = object_id_text(claims.get("statusPageId"));
    let Ok(token_page_id) = Uuid::parse_str(&claimed_page) else {
        return false;
    };
    let claimed_type = claims.get("type").and_then(Value::as_str);
    token_page_id == status_page_id && claimed_type == Some(STATUS_PAGE_MASTER_PASSWORD_TYPE)
}

/// Normalizes an IPv4-mapped IPv6 address (`::ffff:1.2.3.4`) into its IPv4 form.
fn normalize_ip(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(IpAddr::V6(v6), IpAddr::V4),
        IpAddr::V4(v4) => IpAddr::V4(v4),
    }
}

/// Checks whether `client_ip` matches any line in a newline-separated status page `ipWhitelist`
/// (exact IPv4/IPv6 match or IPv4/IPv6 CIDR match; preserves Node's non-widening `/0` behavior).
pub fn is_ip_in_whitelist(client_ip: IpAddr, whitelist_raw: &str) -> bool {
    let normalized_client = normalize_ip(client_ip);
    for raw_line in whitelist_raw.lines() {
        let entry = raw_line.trim();
        if entry.is_empty() {
            continue;
        }
        if let Some((net_str, prefix_str)) = entry.split_once('/') {
            let Ok(prefix) = prefix_str.trim().parse::<u32>() else {
                continue;
            };
            match (normalized_client, net_str.trim().parse::<IpAddr>()) {
                (IpAddr::V4(ip_v4), Ok(IpAddr::V4(net_v4)))
                    if prefix <= 32 && ipv4_cidr_matches(ip_v4, net_v4, prefix) =>
                {
                    return true;
                }
                (IpAddr::V6(ip_v6), Ok(IpAddr::V6(net_v6)))
                    if prefix <= 128 && ipv6_cidr_matches(ip_v6, net_v6, prefix) =>
                {
                    return true;
                }
                _ => {}
            }
            continue;
        }
        if let Ok(entry_ip) = entry.parse::<IpAddr>() {
            if normalize_ip(entry_ip) == normalized_client {
                return true;
            }
        }
    }
    false
}

fn ipv4_cidr_matches(ip: Ipv4Addr, network: Ipv4Addr, prefix: u32) -> bool {
    let ip_u32 = u32::from(ip);
    let net_u32 = u32::from(network);
    // Match Node's IP.isInWhitelist: `/0` degenerates to exact match rather than widening to 0.0.0.0/0.
    if prefix == 0 {
        return ip_u32 == net_u32;
    }
    let mask = !0u32 << (32 - prefix);
    (ip_u32 & mask) == (net_u32 & mask)
}

fn ipv6_cidr_matches(ip: Ipv6Addr, network: Ipv6Addr, prefix: u32) -> bool {
    let ip_u128 = u128::from(ip);
    let net_u128 = u128::from(network);
    if prefix == 0 {
        return ip_u128 == net_u128;
    }
    let mask = !0u128 << (128 - prefix);
    (ip_u128 & mask) == (net_u128 & mask)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;
    use ou_base_api::session_token::sign_ordered;
    use serde_json::json;

    #[test]
    fn cookie_verifiers_cover_legacy_mismatch_and_invalid_claims(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let key = "test-signing-key-for-pg-resolver";
        let page_id = Uuid::new_v4();
        let other_page = Uuid::new_v4();
        let session_id = Uuid::new_v4();
        let user_id = Uuid::new_v4();
        let now_ms = 1_700_000_000_000_i64;
        let exp = (now_ms / 1000) + 3600;

        let make_headers =
            |cookie_name: &str, token: &str| -> Result<HeaderMap, Box<dyn std::error::Error>> {
                let mut h = HeaderMap::new();
                h.insert(
                    header::COOKIE,
                    HeaderValue::from_str(&format!("{cookie_name}={token}"))?,
                );
                Ok(h)
            };

        // Empty statusPageId claim -> None.
        let tok_empty_page = sign_ordered(
            key,
            &[
                ("statusPageId", json!("")),
                ("sessionId", json!(session_id.to_string())),
                ("userId", json!(user_id.to_string())),
                ("purpose", json!(STATUS_PAGE_SESSION_PURPOSE)),
                ("exp", json!(exp)),
            ],
        );
        let h = make_headers(&format!("user-token-{page_id}"), &tok_empty_page)?;
        assert_eq!(
            verify_status_page_session_cookie(&h, page_id, key, now_ms),
            None
        );

        // Legacy token with no `purpose` but valid `sessionId` -> accepted.
        let tok_legacy = sign_ordered(
            key,
            &[
                ("statusPageId", json!(page_id.to_string())),
                ("sessionId", json!(session_id.to_string())),
                ("userId", json!(user_id.to_string())),
                ("exp", json!(exp)),
            ],
        );
        let h = make_headers(&format!("user-token-{page_id}"), &tok_legacy)?;
        assert_eq!(
            verify_status_page_session_cookie(&h, page_id, key, now_ms),
            Some((session_id, user_id))
        );

        // Wrong purpose -> None.
        let tok_bad_purpose = sign_ordered(
            key,
            &[
                ("statusPageId", json!(page_id.to_string())),
                ("sessionId", json!(session_id.to_string())),
                ("userId", json!(user_id.to_string())),
                ("purpose", json!("other")),
                ("exp", json!(exp)),
            ],
        );
        let h = make_headers(&format!("user-token-{page_id}"), &tok_bad_purpose)?;
        assert_eq!(
            verify_status_page_session_cookie(&h, page_id, key, now_ms),
            None
        );

        // Mismatched page_id -> None.
        let tok_other_page = sign_ordered(
            key,
            &[
                ("statusPageId", json!(other_page.to_string())),
                ("sessionId", json!(session_id.to_string())),
                ("userId", json!(user_id.to_string())),
                ("purpose", json!(STATUS_PAGE_SESSION_PURPOSE)),
                ("exp", json!(exp)),
            ],
        );
        let h = make_headers(&format!("user-token-{page_id}"), &tok_other_page)?;
        assert_eq!(
            verify_status_page_session_cookie(&h, page_id, key, now_ms),
            None
        );

        // Master password cookie: missing, invalid JWT, non-UUID statusPageId, valid.
        assert!(!verify_master_password_cookie(
            &HeaderMap::new(),
            page_id,
            key,
            now_ms
        ));
        let mp_name = format!("{STATUS_PAGE_MASTER_PASSWORD_COOKIE_PREFIX}{page_id}");
        let h_bad_jwt = make_headers(&mp_name, "not-a-jwt")?;
        assert!(!verify_master_password_cookie(
            &h_bad_jwt, page_id, key, now_ms
        ));

        let tok_bad_uuid = sign_ordered(
            key,
            &[
                ("statusPageId", json!("not-a-uuid")),
                ("type", json!(STATUS_PAGE_MASTER_PASSWORD_TYPE)),
                ("exp", json!(exp)),
            ],
        );
        let h_bad_uuid = make_headers(&mp_name, &tok_bad_uuid)?;
        assert!(!verify_master_password_cookie(
            &h_bad_uuid,
            page_id,
            key,
            now_ms
        ));

        let tok_ok_mp = sign_ordered(
            key,
            &[
                ("statusPageId", json!(page_id.to_string())),
                ("type", json!(STATUS_PAGE_MASTER_PASSWORD_TYPE)),
                ("exp", json!(exp)),
            ],
        );
        let h_ok_mp = make_headers(&mp_name, &tok_ok_mp)?;
        assert!(verify_master_password_cookie(
            &h_ok_mp, page_id, key, now_ms
        ));

        Ok(())
    }

    #[test]
    fn ip_whitelist_handles_malformed_cidr_and_ipv6_prefix_zero(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let v6_exact: IpAddr = "2001:db8::1".parse()?;
        let v6_other: IpAddr = "2001:db8::2".parse()?;
        let v4: IpAddr = "198.51.100.7".parse()?;

        assert!(is_ip_in_whitelist(
            v6_exact,
            "not-a-cidr/abc\n2001:db8::1/0\n"
        ));
        assert!(!is_ip_in_whitelist(v6_other, "2001:db8::1/0"));
        assert!(is_ip_in_whitelist(v6_other, "2001:db8::/64"));
        assert!(is_ip_in_whitelist(v4, "198.51.100.7/0"));
        assert!(!is_ip_in_whitelist(v4, "198.51.100.8/0\nnot-an-ip/xyz"));
        Ok(())
    }
}
