//! StatusPage, Dashboard, and Form private-user authentication routers.

use super::*;

// ============================================================================
// 6. StatusPage, Dashboard & Form Private User Auth Routers
// ============================================================================

pub(super) async fn issue_private_sso_login_code_redirect(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    email: &str,
    sso_binding: PrivateSsoBinding,
    provider_name: &str,
) -> Result<Response, AuthError> {
    let res = state
        .store
        .find_private_resource(kind, resource_id)
        .await?
        .ok_or_else(|| AuthError::NotFound("Private resource not found.".to_string()))?;
    let user = state.store.private_user_of_provider(&res, email).await?;
    let code = generate_opaque_token();
    let payload = json!({
        "userId": user.id,
        "ssoBinding": sso_binding,
        "ssoProviderName": provider_name,
        "issuedAt": Utc::now().to_rfc3339(),
    })
    .to_string();
    state
        .challenges
        .set(
            &format!("private-login-code-{kind:?}-{resource_id}-{code}"),
            payload,
            Duration::from_secs(300),
        )
        .await?;
    let sep = if res.public_url.contains('?') {
        "&"
    } else {
        "?"
    };
    let mut redirect = found(&format!("{}{sep}loginCode={code}", res.public_url))?;
    // The address carries a sign-in: nothing on the way keeps it.
    message_page::set_no_cache_headers(&mut redirect);
    Ok(redirect)
}

/// The text `data[key]` holds, as `kind`'s Node routes read it: a status
/// page's through its model (`BaseModel.fromJSON`), so as text or in
/// `text_type`'s envelope; a dashboard's or a form's as text alone
/// (`readText`: anything else is no credential).
pub(super) fn private_field<'a>(
    kind: PrivateResourceKind,
    data: &'a Value,
    key: &str,
    text_type: TextType,
) -> Option<&'a str> {
    match kind {
        PrivateResourceKind::StatusPage => typed_text(data, key, text_type),
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => field_str(data, key),
    }
}

/// The status page a sign-in names: its id, as text or the `ObjectID` its
/// pages send.
pub(super) fn status_page_id(data: &Value) -> Result<&str, AuthError> {
    CredentialGuard::assert_present(
        typed_text(data, "statusPageId", TextType::ObjectId),
        "Status Page ID",
        None,
    )
}

/// Status-page email branding and custom SMTP delivery context (#13939).
pub(super) fn status_page_delivery(
    details: &PrivateResourceDetails,
) -> Option<StatusPageEmailDelivery> {
    (details.config.kind == PrivateResourceKind::StatusPage).then(|| StatusPageEmailDelivery {
        status_page_id: details.config.resource_id.clone(),
        logo_url: details.logo_url.clone(),
        smtp_config_id: details.smtp_config_id.clone(),
    })
}

/// Per-resource refusal when a private resource is missing, archived, or turned off (#13939).
pub(super) fn private_resource_not_found(kind: PrivateResourceKind) -> AuthError {
    match kind {
        PrivateResourceKind::StatusPage => AuthError::BadData("Status Page not found".to_string()),
        PrivateResourceKind::Dashboard => AuthError::NotFound("Dashboard not found".to_string()),
        PrivateResourceKind::Form => AuthError::NotFound(
            "This form is not available. It may have been turned off, or the link may be out of date."
                .to_string(),
        ),
    }
}

/// Verifies the caller's IP address is allowed by `details.ip_allowlist`.
pub(super) fn check_private_resource_ip(
    kind: PrivateResourceKind,
    details: &PrivateResourceDetails,
    meta: &RequestMeta,
) -> Result<(), AuthError> {
    let client_ip = meta.client_ip.as_deref();
    if ip_allowlist_allows(&details.ip_allowlist, client_ip) {
        return Ok(());
    }
    Err(AuthError::Forbidden(match (kind, client_ip) {
        (PrivateResourceKind::StatusPage, Some(ip)) => {
            format!("Your IP address {ip} is blocked from accessing this status page.")
        }
        (PrivateResourceKind::StatusPage, None) => {
            "Unable to verify IP address for status page access.".to_string()
        }
        (PrivateResourceKind::Dashboard, Some(ip)) => {
            format!("Your IP address {ip} is blocked from accessing this dashboard.")
        }
        (PrivateResourceKind::Dashboard, None) => {
            "Unable to verify IP address for dashboard access.".to_string()
        }
        (PrivateResourceKind::Form, _) => {
            "This form can only be opened from an allowed network.".to_string()
        }
    }))
}

/// `kind`'s `resource_id`, when it exists, is active, and asks its visitors to
/// sign in as private users (not public and not master-password protected) (#13939).
pub(super) async fn sign_in_resource(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<PrivateResourceDetails, AuthError> {
    let details = state
        .store
        .find_private_resource_details(kind, resource_id)
        .await?
        .filter(|d| !d.is_archived)
        .ok_or_else(|| private_resource_not_found(kind))?;
    // Before an address is looked at: a visitor the page itself is closed to signs in nowhere.
    check_private_resource_ip(kind, &details, meta)?;
    if !details.config.require_sign_in || details.has_master_password {
        let message = match kind {
            PrivateResourceKind::StatusPage => {
                "Status Page does not allow private user password authentication."
            }
            PrivateResourceKind::Dashboard => {
                "This dashboard does not ask its visitors to sign in. Open its link to view it."
            }
            PrivateResourceKind::Form => {
                "This form does not ask its visitors to sign in. Open its link to fill it in."
            }
        };
        return Err(AuthError::BadData(message.to_string()));
    }
    Ok(details)
}

/// `kind`'s `resource_id`, when its visitors sign in with a password (#13939).
pub(super) async fn password_resource(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<PrivateResourceDetails, AuthError> {
    let details = sign_in_resource(state, kind, resource_id, meta).await?;
    if !details.config.allow_password_sign_in {
        let message = match kind {
            PrivateResourceKind::StatusPage => {
                "Status Page supports authentication by SSO. You cannot use email and password for authentication."
            }
            PrivateResourceKind::Dashboard => {
                "This dashboard signs its visitors in with single sign-on only. Use Sign in with SSO."
            }
            PrivateResourceKind::Form => {
                "This form signs its visitors in with single sign-on only. Use Sign in with SSO."
            }
        };
        return Err(AuthError::BadData(message.to_string()));
    }
    Ok(details)
}

/// What somebody reads whose address or password is not right: never which of the two.
const WRONG_CREDENTIALS: &str = "That email and password do not match. Try again, or use Forgot password to choose a new password.";

pub(super) async fn private_login_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    headers: &HeaderMap,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    password_resource(state, kind, resource_id, meta).await?;
    let email = CredentialGuard::assert_present(
        private_field(kind, data, "email", TextType::Email),
        "Email",
        None,
    )?;
    let password = present_password(private_field(
        kind,
        data,
        "password",
        TextType::HashedString,
    ))?;
    let user_opt = state
        .store
        .find_private_user_by_email(kind, resource_id, email)
        .await?;
    let Some(mut user) = user_opt.filter(|u| !u.password_hash.is_empty()) else {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(WRONG_CREDENTIALS.to_string()));
    };
    let outcome = PasswordHash::verify_with_rotation(
        password,
        &user.password_hash,
        user.password_salt.as_deref(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    if !outcome.matched {
        return Err(AuthError::BadData(WRONG_CREDENTIALS.to_string()));
    }
    if outcome.needs_upgrade {
        let user_id = user.id.as_str();
        let stored_hash = user.password_hash.as_str();
        let stored_salt = user.password_salt.as_deref();
        let stored = store_password_again(state, password, |hash, salt| async move {
            let store = state.store.as_ref();
            store
                .upgrade_private_user_password_hash(
                    kind,
                    user_id,
                    stored_hash,
                    stored_salt,
                    &hash,
                    &salt,
                )
                .await
        });
        if let Some(stored) = stored.await {
            (user.password_hash, user.password_salt) = (stored.hash, stored.salt);
        }
    }
    let signed_in = PrivateSignIn {
        sign_in: Some(SessionSignIn::simple(SignInMethod::Password)),
        sso_binding: None,
        client: private_session_client(headers, Some(data), meta),
    };
    issue_private_session_response(state, kind, resource_id, &user, signed_in, true, meta).await
}

/// How somebody has just signed in to a private page, and from where.
pub(super) struct PrivateSignIn {
    /// How. `None` for a login code that names no provider.
    sign_in: Option<SessionSignIn>,
    /// The single sign-on provider that signed them in, when one did.
    sso_binding: Option<PrivateSsoBinding>,
    /// The address, browser and device.
    client: PrivateSessionClient,
}

/// From where a request to a private page came, as the page's session keeps it: `data` is what
/// it sent, which may name the device too.
fn private_session_client(
    headers: &HeaderMap,
    data: Option<&Value>,
    meta: &RequestMeta,
) -> PrivateSessionClient {
    let user_agent = headers.get(http::header::USER_AGENT);
    PrivateSessionClient {
        ip_address: meta.client_ip.clone(),
        user_agent: user_agent
            .and_then(|value| value.to_str().ok())
            .map(ToString::to_string),
        device: extract_device_info(headers, data),
    }
}

/// Signs `user` in to `kind`'s `resource_id`: a new session that keeps how and from where
/// they `signed_in`, its cookies, and the answer Node's route gives
/// ([`private_user_answer`]), carrying the access token when `answers_token` (a status
/// page's password sign-in).
pub(super) async fn issue_private_session_response(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    user: &PrivateUserRecord,
    signed_in: PrivateSignIn,
    answers_token: bool,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    // A new password ends the last one and the links from before it, and a sign-in by either.
    let sign_in = signed_in.sign_in.as_ref();
    let is_by_password_or_link = sign_in.is_some_and(|sign_in| {
        matches!(
            sign_in.method,
            SignInMethod::Password | SignInMethod::SignInLink
        )
    });
    let session = state
        .store
        .create_private_session_with_options(CreatePrivateSessionInput {
            kind,
            resource_id: resource_id.to_string(),
            user_id: user.id.clone(),
            sso_binding: signed_in.sso_binding,
            sign_in: signed_in.sign_in,
            origin: Some(meta.origin.clone()),
            client: signed_in.client,
            password_read: is_by_password_or_link.then(|| user.stored_password()),
        })
        .await?;
    let refresh_ttl = (session.expires_at - Utc::now()).num_seconds().max(60);
    let (access_token, cookies) = build_private_tokens_and_cookies(
        state,
        kind,
        resource_id,
        user,
        &session,
        refresh_ttl,
        meta.cookie_protocol,
    )?;
    if kind == PrivateResourceKind::StatusPage {
        InvitationEmailWindow::end_for_status_page(&*state.challenges, resource_id, &user.email)
            .await;
    }
    let token = answers_token.then_some(access_token.as_str());
    let answer = private_user_answer(kind, user, token);
    Ok(json_with_cookies(StatusCode::OK, answer, &cookies))
}

/// What a private sign-in answers, as Node's routes answer it: a status
/// page's private user (`StatusPagePrivateUser`'s `_id`, `email`,
/// `statusPageId` and `projectId`, as `BaseModel.toJSON` writes them), with
/// `token` in `_miscData` when there is one; a dashboard's or a form's
/// address alone. The tokens themselves travel in the cookies.
pub(super) fn private_user_answer(
    kind: PrivateResourceKind,
    user: &PrivateUserRecord,
    token: Option<&str>,
) -> Value {
    match kind {
        PrivateResourceKind::StatusPage => {
            let mut answer = json!({
                "_id": user.id,
                "email": typed("Email", &user.email),
                "statusPageId": typed("ObjectID", &user.resource_id),
                "projectId": typed("ObjectID", &user.project_id),
            });
            if let Some(token) = token {
                answer["_miscData"] = json!({ "token": token });
            }
            answer
        }
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            json!({ "email": user.email })
        }
    }
}

pub(super) fn build_private_tokens_and_cookies(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    user: &PrivateUserRecord,
    session: &PrivateSessionRecord,
    refresh_ttl: i64,
    cookie_protocol: HttpProtocol,
) -> Result<(String, Vec<BuiltCookie>), AuthError> {
    let key = &state.config.token_signing_key;
    let p = cookie_protocol;
    match kind {
        PrivateResourceKind::StatusPage => {
            let acc = JsonWebToken::sign_status_page_session_token(
                key,
                &StatusPageSessionClaims {
                    user_id: user.id.clone(),
                    email: user.email.clone(),
                    status_page_id: resource_id.to_string(),
                    session_id: session.id.clone(),
                },
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_status_page_sign_out_token(
                key,
                &StatusPageSignOutClaims {
                    status_page_id: resource_id.to_string(),
                    user_id: user.id.clone(),
                    session_id: session.id.clone(),
                },
                refresh_ttl,
                None,
            )?;
            let cookies = build_status_page_session_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
        PrivateResourceKind::Dashboard => {
            let claims = DashboardPrivateUserSessionClaims {
                dashboard_id: resource_id.to_string(),
                user_id: user.id.clone(),
                session_id: session.id.clone(),
            };
            let acc = JsonWebToken::sign_dashboard_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::DashboardPrivateUserSession,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_dashboard_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut,
                refresh_ttl,
                None,
            )?;
            let cookies = build_dashboard_private_user_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
        PrivateResourceKind::Form => {
            let claims = FormPrivateUserSessionClaims {
                form_id: resource_id.to_string(),
                user_id: user.id.clone(),
                session_id: session.id.clone(),
            };
            let acc = JsonWebToken::sign_form_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::FormPrivateUserSession,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                None,
            )?;
            let so = JsonWebToken::sign_form_private_user_token(
                key,
                &claims,
                JsonWebTokenPurpose::FormPrivateUserSessionSignOut,
                refresh_ttl,
                None,
            )?;
            let cookies = build_form_private_user_cookies(
                resource_id,
                &acc,
                &session.refresh_token,
                &so,
                DEFAULT_ACCESS_TOKEN_LIFETIME_SECONDS,
                refresh_ttl,
                p,
            );
            Ok((acc, cookies))
        }
    }
}

/// Node's private refresh routes (`/refresh-token/:statuspageid` and the
/// dashboard's and form's `/private-user/refresh-token/:id`): the refresh
/// token from the page's own cookie only. Each refusal ends the session it
/// names where Node's does, for Node's reason, takes the page's session
/// cookies away, and answers 401 in Node's words for that page; a status
/// page's visitor who has entered its master password is answered `{}`.
/// The name of the cookie a visitor's refresh token is kept in.
pub(super) fn private_refresh_token_cookie(kind: PrivateResourceKind, resource_id: &str) -> String {
    match kind {
        PrivateResourceKind::StatusPage => {
            cookie_names::status_page_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Dashboard => {
            cookie_names::dashboard_private_user_refresh_token_cookie(resource_id)
        }
        PrivateResourceKind::Form => {
            cookie_names::form_private_user_refresh_token_cookie(resource_id)
        }
    }
}

pub(super) async fn private_refresh_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let cookie_protocol = meta.cookie_protocol;
    let cookies = request_cookies(headers);
    let words = PrivateRefreshWords::of(kind);
    let is_status_page = kind == PrivateResourceKind::StatusPage;
    let cookie_name = private_refresh_token_cookie(kind, resource_id);
    let Some(token) = cookies.get(&cookie_name).filter(|t| !t.is_empty()) else {
        if is_status_page && has_master_password_access(state, resource_id, &cookies).await {
            if let Some(details) = state
                .store
                .find_private_resource_details(kind, resource_id)
                .await?
            {
                if details.is_archived {
                    let removed =
                        private_session_removal_cookies(kind, resource_id, cookie_protocol);
                    return Ok(attach_cookies(
                        private_resource_not_found(kind).into_response(),
                        &removed,
                    ));
                }
                if let Err(err) = check_private_resource_ip(kind, &details, meta) {
                    let removed =
                        private_session_removal_cookies(kind, resource_id, cookie_protocol);
                    return Ok(attach_cookies(err.into_response(), &removed));
                }
            }
        }
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.signed_out,
            cookie_protocol,
        )
        .await);
    };
    if let Err(err) = sign_in_resource(state, kind, resource_id, meta).await {
        let removed = private_session_removal_cookies(kind, resource_id, cookie_protocol);
        if is_status_page && has_master_password_access(state, resource_id, &cookies).await {
            if let Some(details) = state
                .store
                .find_private_resource_details(kind, resource_id)
                .await?
                .filter(|d| !d.is_archived && d.has_master_password)
            {
                if check_private_resource_ip(kind, &details, meta).is_ok() {
                    return Ok(json_with_cookies(StatusCode::OK, json!({}), &removed));
                }
            }
        }
        return Ok(attach_cookies(err.into_response(), &removed));
    }
    let store = &state.store;
    let now = Utc::now();
    // A status page finds a session that has expired, to end it; a
    // dashboard or form looks only for one that has not.
    let found = store.find_live_private_session(kind, token).await?;
    let Some(session) = found.filter(|s| is_status_page || s.expires_at > now) else {
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.expired,
            cookie_protocol,
        )
        .await);
    };
    let end = |reason: &'static str| store.end_private_session(kind, &session.id, reason);
    if session.resource_id != resource_id {
        end(words.mismatch_reason).await?;
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.expired,
            cookie_protocol,
        )
        .await);
    }
    if session.expires_at <= now {
        end("Refresh token expired").await?;
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.expired,
            cookie_protocol,
        )
        .await);
    }
    let user = store
        .find_private_user_by_id(kind, &session.user_id)
        .await?;
    // A dashboard's or form's visitor must still be its own.
    let user = user.filter(|u| is_status_page || u.resource_id == resource_id);
    let Some(user) = user else {
        end(words.user_gone_reason).await?;
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.user_gone,
            cookie_protocol,
        )
        .await);
    };
    let client = private_session_client(headers, None, meta);
    let renewed = store
        .renew_private_session(kind, &session.id, token, &client)
        .await?;
    let Some(session) = renewed else {
        return Ok(private_refresh_refusal(
            state,
            kind,
            resource_id,
            &cookies,
            words.expired,
            cookie_protocol,
        )
        .await);
    };
    let refresh_ttl = (session.expires_at - Utc::now()).num_seconds().max(60);
    let (acc, out_cookies) = build_private_tokens_and_cookies(
        state,
        kind,
        resource_id,
        &user,
        &session,
        refresh_ttl,
        cookie_protocol,
    )?;
    let answer = private_user_answer(kind, &user, Some(&acc));
    Ok(json_with_cookies(StatusCode::OK, answer, &out_cookies))
}

/// What Node's private refresh routes say, and the reasons they end a
/// session for, for each kind of page.
#[derive(Debug, Clone, Copy)]
pub(super) struct PrivateRefreshWords {
    /// No refresh token was sent.
    signed_out: &'static str,
    /// The session has ended, or another page's was sent.
    expired: &'static str,
    /// Why a session sent to another page's route is ended.
    mismatch_reason: &'static str,
    /// Why a session whose visitor is gone is ended.
    user_gone_reason: &'static str,
    /// What a session whose visitor is gone is told.
    user_gone: &'static str,
}

impl PrivateRefreshWords {
    fn of(kind: PrivateResourceKind) -> Self {
        // `DASHBOARD_SESSION_EXPIRED_MESSAGE`, `FORM_SESSION_EXPIRED_MESSAGE`.
        let ended = "Your session has ended. Sign in again.";
        match kind {
            PrivateResourceKind::StatusPage => Self {
                signed_out: "You are signed out. Please sign in again.",
                expired: SESSION_EXPIRED_MESSAGE,
                mismatch_reason: "Status page mismatch",
                user_gone_reason: "User not found",
                user_gone: "Account no longer exists.",
            },
            PrivateResourceKind::Dashboard => Self {
                signed_out: "You are signed out. Sign in to view this dashboard.",
                expired: ended,
                mismatch_reason: "Dashboard mismatch",
                user_gone_reason: "Private user removed",
                user_gone: ended,
            },
            PrivateResourceKind::Form => Self {
                signed_out: "You are signed out. Sign in to open this form.",
                expired: ended,
                mismatch_reason: "Form mismatch",
                user_gone_reason: "Private user removed",
                user_gone: ended,
            },
        }
    }
}

/// A private refresh refused with `message` (`endRefresh`): the page's
/// session cookies taken away, and 401 - or, for a status page whose master
/// password the visitor has entered, `{}` (`respondWithMasterPasswordAccess`).
pub(super) async fn private_refresh_refusal(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: &BTreeMap<String, String>,
    message: &str,
    cookie_protocol: HttpProtocol,
) -> Response {
    let removed = private_session_removal_cookies(kind, resource_id, cookie_protocol);
    let is_status_page = kind == PrivateResourceKind::StatusPage;
    if is_status_page && has_master_password_access(state, resource_id, cookies).await {
        return json_with_cookies(StatusCode::OK, json!({}), &removed);
    }
    let refusal = AuthError::NotAuthenticated(message.to_string());
    attach_cookies(refusal.into_response(), &removed)
}

pub(super) fn private_session_removal_cookies(
    kind: PrivateResourceKind,
    resource_id: &str,
    protocol: HttpProtocol,
) -> Vec<BuiltCookie> {
    match kind {
        PrivateResourceKind::StatusPage => build_status_page_session_removal(resource_id, protocol),
        PrivateResourceKind::Dashboard => {
            build_dashboard_private_user_removal(resource_id, protocol)
        }
        PrivateResourceKind::Form => build_form_private_user_removal(resource_id, protocol),
    }
}

/// Whether a visitor has entered status page `status_page_id`'s master
/// password (`hasValidMasterPasswordSession`): its cookie holds a signed
/// payload for that page, of the master password's type, and bound to the
/// currently stored master password hash via `pwv`.
pub(super) async fn has_master_password_access(
    state: &IdentityAppState,
    status_page_id: &str,
    cookies: &BTreeMap<String, String>,
) -> bool {
    let cookie = cookies.get(&cookie_names::status_page_master_password_cookie(
        status_page_id,
    ));
    let key = &state.config.token_signing_key;
    let Some(payload) = cookie.and_then(|token| {
        JsonWebToken::decode_json_payload(key, token, DecodeOptions::default()).ok()
    }) else {
        return false;
    };
    if payload.get("statusPageId").and_then(Value::as_str) != Some(status_page_id)
        || payload.get("type").and_then(Value::as_str) != Some(MASTER_PASSWORD_COOKIE_TYPE)
    {
        return false;
    }
    let Ok(Some(stored_hash)) = state
        .store
        .find_status_page_master_password_hash(status_page_id)
        .await
    else {
        return false;
    };
    let expected_pwv = ou_crypto::credential_version_tag(
        key.active_key(),
        "status-page-master-password-v1",
        status_page_id,
        &stored_hash,
    );
    payload
        .get("pwv")
        .and_then(Value::as_str)
        .is_some_and(|pwv| ou_crypto::timing_safe_equal(pwv, &expected_pwv))
}

/// What a status page's master password cookie says it is
/// (`MASTER_PASSWORD_COOKIE_IDENTIFIER`).
pub(super) const MASTER_PASSWORD_COOKIE_TYPE: &str = "status-page-master-password";

/// Ends the session of a status page's, dashboard's or form's visitor, and
/// leaves the browser none of its cookies - a status page's master password
/// among them. A session that could not be ended is answered as a failure,
/// its cookies gone all the same.
pub(super) async fn private_logout_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let cookie_protocol = meta.cookie_protocol;
    let mut removed = private_session_removal_cookies(kind, resource_id, cookie_protocol);
    if kind == PrivateResourceKind::StatusPage {
        removed.extend(build_status_page_sign_out_removal(
            resource_id,
            cookie_protocol,
        ));
    }
    let signed_out_from = meta.client_ip.as_deref();
    let ended =
        end_private_session_signed_out_of(state, kind, resource_id, headers, signed_out_from).await;
    let answer = match ended {
        Ok(()) => empty_success(),
        Err(error) => error.into_response(),
    };
    Ok(attach_cookies(answer, &removed))
}

/// Ends the live session a visitor's sign-out holds: the one its refresh
/// token names, or, when a renewal whose answer never came back gave the
/// session another, the one the sign-out cookie names (#8671).
pub(super) async fn end_private_session_signed_out_of(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    headers: &HeaderMap,
    signed_out_from: Option<&str>,
) -> Result<(), AuthError> {
    let store = &state.store;
    let cookies = request_cookies(headers);
    let refresh_token = cookies
        .get(&private_refresh_token_cookie(kind, resource_id))
        .filter(|token| !token.is_empty());
    if let Some(refresh_token) = refresh_token {
        let session = store.find_live_private_session(kind, refresh_token).await?;
        let session = session.filter(|s| s.resource_id.eq_ignore_ascii_case(resource_id));
        if let Some(session) = session {
            let has_ended = store
                .revoke_private_session(&session.id, signed_out_from)
                .await?;
            if has_ended {
                return Ok(());
            }
        }
    }
    if let Some(session_id) = private_session_to_sign_out(state, kind, resource_id, &cookies) {
        store
            .revoke_private_session(&session_id, signed_out_from)
            .await?;
    }
    Ok(())
}

/// The session the sign-out cookie of `kind`'s `resource_id` names, when it
/// is one this server signed for that page.
pub(super) fn private_session_to_sign_out(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    cookies: &BTreeMap<String, String>,
) -> Option<String> {
    let key = &state.config.token_signing_key;
    let options = DecodeOptions::default();
    let (session_id, signed_for) = match kind {
        PrivateResourceKind::StatusPage => {
            let token = cookies.get(&cookie_names::status_page_sign_out_cookie(resource_id))?;
            let purpose = JsonWebTokenPurpose::StatusPageSessionSignOut;
            let claims: StatusPageSignOutClaims =
                JsonWebToken::decode_typed(key, token, purpose, options).ok()?;
            (claims.session_id, claims.status_page_id)
        }
        PrivateResourceKind::Dashboard => {
            let name = cookie_names::dashboard_private_user_sign_out_cookie(resource_id);
            let purpose = JsonWebTokenPurpose::DashboardPrivateUserSessionSignOut;
            let claims: DashboardPrivateUserSessionClaims =
                JsonWebToken::decode_typed(key, cookies.get(&name)?, purpose, options).ok()?;
            (claims.session_id, claims.dashboard_id)
        }
        PrivateResourceKind::Form => {
            let name = cookie_names::form_private_user_sign_out_cookie(resource_id);
            let purpose = JsonWebTokenPurpose::FormPrivateUserSessionSignOut;
            let claims: FormPrivateUserSessionClaims =
                JsonWebToken::decode_typed(key, cookies.get(&name)?, purpose, options).ok()?;
            (claims.session_id, claims.form_id)
        }
    };
    signed_for
        .eq_ignore_ascii_case(resource_id)
        .then_some(session_id)
}

/// A reset link for the private user of `kind`'s `resource_id` at the
/// address `data` names, if there is one (the forgot-password routes): its
/// token goes into the email alone, and is kept only as Node keeps it - its
/// hash, working for a day. Every address is answered alike, and as fast:
/// the link is made and sent after the answer.
pub(super) async fn private_forgot_password_common(
    state: &Arc<IdentityAppState>,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    client: &str,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let email = CredentialGuard::assert_present(
        private_field(kind, data, "email", TextType::Email),
        "Email",
        None,
    )?;
    let details = password_resource(state, kind, resource_id, meta).await?;
    // Counted before the token is replaced, so the link in the latest email
    // still works, and before the address is looked up, so a refusal says
    // nothing about who is a private user.
    let message = match kind {
        PrivateResourceKind::StatusPage => MessageKind::StatusPagePasswordReset,
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            MessageKind::PrivateUserPasswordReset
        }
    };
    state
        .message_limits
        .assert_may_send(client, message, email)
        .await?;
    let user = state
        .store
        .find_private_user_by_email(kind, resource_id, email)
        .await?;
    if let Some(user) = user {
        let (state, origin) = (Arc::clone(state), meta.origin.clone());
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_private_password_link(&state, kind, &details, &user.id, &origin).await;
            sent.unwrap_or_else(|error| {
                tracing::error!(%error, "A private user's password link was not sent.");
            });
        });
    }
    Ok(empty_success())
}

/// Emails the private user `user_id` of `details`' page the link to choose a
/// password, asked for from `origin`.
pub(super) async fn email_private_password_link(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    details: &PrivateResourceDetails,
    user_id: &str,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let resource = &details.config;
    let token = Uuid::new_v4().to_string();
    let token_hash = hash_link_token(&token, &state.config.encryption_secret);
    let expires_at = Utc::now() + ChronoDuration::days(RESET_PASSWORD_LINK_EXPIRY_DAYS);
    let link = PrivateUserLink::ResetPassword;
    let kept = state
        .store
        .keep_private_user_link(kind, user_id, link, &token_hash, expires_at)
        .await?;
    let Some(user) = kept else {
        return Ok(());
    };
    let base = resource.public_url.trim_end_matches('/');
    let (ext_kind, link) = match kind {
        PrivateResourceKind::StatusPage => (
            ExtendedAccountMailKind::StatusPageForgotPassword,
            format!("{base}/reset-password/{token}"),
        ),
        PrivateResourceKind::Dashboard => (
            ExtendedAccountMailKind::PrivateUserForgotPassword,
            format!("{base}/reset-password/{token}"),
        ),
        PrivateResourceKind::Form => {
            let separator = if resource.public_url.contains('?') {
                '&'
            } else {
                '?'
            };
            let url = &resource.public_url;
            let token = encode_uri_component(&token);
            let link = format!("{url}{separator}resetPasswordToken={token}");
            (ExtendedAccountMailKind::PrivateUserForgotPassword, link)
        }
    };
    let subject = format!("Password Reset Request for {}", resource.name);
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ext_kind,
            to: user.email,
            subject,
            link: Some(link),
            home_url: Some(resource.public_url.clone()),
            resource_name: Some(resource.name.clone()),
            project_id: Some(resource.project_id.clone()),
            origin: Some(asked_from(origin)),
            status_page_delivery: status_page_delivery(details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
            sso_provider: None,
            language: None,
        })
        .await;
    Ok(())
}

/// A new password from a reset link of `kind`'s `resource_id`, while the
/// link works: enforces `NewPasswordRule`, stores the password with both
/// links cleared and all sessions ended, or nothing of it, ends any
/// status-page invitation email window, and emails `"Password Changed."`
/// (#13939).
pub(super) async fn private_reset_password_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let token = CredentialGuard::assert_present(
        field_str(data, "resetPasswordToken"),
        "Reset password token",
        Some(INCOMPLETE_RESET_LINK_MESSAGE),
    )?;
    let password = present_password(private_field(
        kind,
        data,
        "password",
        TextType::HashedString,
    ))?;
    let details = password_resource(state, kind, resource_id, meta).await?;
    let resource = &details.config;
    let token_hash = hash_link_token(token, &state.config.encryption_secret);
    let link_is_invalid = || AuthError::BadData(RESET_LINK_INVALID_MESSAGE.to_string());
    let user = state
        .store
        .find_private_user_by_reset_token(kind, resource_id, &token_hash)
        .await?
        .ok_or_else(link_is_invalid)?;
    let expires_at = user.reset_password_expires_at;
    if expires_at.is_none_or(|at| has_expired(at, Utc::now())) {
        return Err(AuthError::BadData(RESET_LINK_EXPIRED_MESSAGE.to_string()));
    }
    if let Some(error) = password_validation_error(password) {
        return Err(AuthError::BadData(error.to_string()));
    }
    let had_password = !user.password_hash.is_empty();
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)?;
    let user = state
        .store
        .reset_private_user_password(&user, &hash, &salt)
        .await?
        .ok_or_else(link_is_invalid)?;
    if kind == PrivateResourceKind::StatusPage {
        InvitationEmailWindow::end_for_status_page(&*state.challenges, resource_id, &user.email)
            .await;
    }
    // A first password, set with an invitation's link or one they asked for, changed nothing.
    if !had_password {
        return Ok(empty_success());
    }
    let ext_kind = match kind {
        PrivateResourceKind::StatusPage => ExtendedAccountMailKind::StatusPagePasswordChanged,
        PrivateResourceKind::Dashboard | PrivateResourceKind::Form => {
            ExtendedAccountMailKind::PrivateUserPasswordChanged
        }
    };
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ext_kind,
            to: user.email,
            subject: "Password Changed.".to_string(),
            link: None,
            home_url: Some(resource.public_url.clone()),
            resource_name: Some(resource.name.clone()),
            project_id: Some(resource.project_id.clone()),
            origin: Some(asked_from(&meta.origin)),
            status_page_delivery: status_page_delivery(&details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
            sso_provider: None,
            language: None,
        })
        .await;
    Ok(empty_success())
}

pub(super) async fn private_exchange_code_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    data: &Value,
    headers: &HeaderMap,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let code = CredentialGuard::assert_present(
        field_str(data, "loginCode").or_else(|| field_str(data, "code")),
        "Login Code",
        None,
    )?;
    sign_in_resource(state, kind, resource_id, meta).await?;
    let stored_payload = state
        .challenges
        .take(&format!("private-login-code-{kind:?}-{resource_id}-{code}"))
        .await?
        .ok_or_else(|| {
            let spent = "This sign-in link is not valid or has expired.";
            AuthError::BadData(match kind {
                PrivateResourceKind::StatusPage => spent.to_string(),
                _ => format!("{spent} Sign in again."),
            })
        })?;
    let (user_id, sso_binding, sign_in, issued_at) =
        if let Ok(parsed) = serde_json::from_str::<Value>(&stored_payload) {
            if let Some(uid) = parsed.get("userId").and_then(Value::as_str) {
                let binding = parsed.get("ssoBinding").and_then(|value| {
                    serde_json::from_value::<PrivateSsoBinding>(value.clone()).ok()
                });
                let provider_name = parsed.get("ssoProviderName").and_then(Value::as_str);
                let sign_in = binding
                    .as_ref()
                    .map(|binding| single_sign_on(binding, provider_name));
                let issued_at = parsed
                    .get("issuedAt")
                    .and_then(Value::as_str)
                    .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                    .map(|dt| dt.with_timezone(&Utc))
                    .unwrap_or_else(Utc::now);
                (uid.to_string(), binding, sign_in, issued_at)
            } else {
                (stored_payload, None, None, Utc::now())
            }
        } else {
            (stored_payload, None, None, Utc::now())
        };
    let user = state
        .store
        .find_private_user_by_id(kind, &user_id)
        .await?
        .ok_or_else(|| AuthError::NotFound("Private user not found.".to_string()))?;
    if user.resource_id != resource_id {
        return Err(AuthError::BadData(
            "Sign-in code is invalid or expired.".to_string(),
        ));
    }
    // Verify the SSO provider that issued the login code is still enabled and has
    // not ended sign-ins, and that non-SSO codes are refused on SSO-required resources
    // (`StatusPageAuthentication.ts:399-445`).
    if !state
        .store
        .is_private_sign_in_sso_valid(kind, resource_id, sso_binding.as_ref(), issued_at)
        .await?
    {
        return Err(AuthError::BadData(
            "Sign-in code is invalid or expired.".to_string(),
        ));
    }
    let signed_in = PrivateSignIn {
        sign_in,
        sso_binding,
        client: private_session_client(headers, Some(data), meta),
    };
    issue_private_session_response(state, kind, resource_id, &user, signed_in, false, meta).await
}

/// A sign-in through the provider `binding` names, called `provider_name` then.
fn single_sign_on(binding: &PrivateSsoBinding, provider_name: Option<&str>) -> SessionSignIn {
    let method = match binding.method {
        PrivateSsoMethod::Saml => SignInMethod::Saml,
        PrivateSsoMethod::Oidc => SignInMethod::OpenIdConnect,
    };
    SessionSignIn {
        sso_provider_name: provider_name.map(ToString::to_string),
        ..SessionSignIn::simple(method)
    }
}

pub(super) async fn private_sign_in_methods_common(
    state: &IdentityAppState,
    kind: PrivateResourceKind,
    resource_id: &str,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let details = sign_in_resource(state, kind, resource_id, meta).await?;
    let res = details.config;
    let saml = state.store.list_scoped_saml_providers(resource_id).await?;
    let oidc = state.store.list_scoped_oidc_providers(resource_id).await?;
    Ok((
        StatusCode::OK,
        Json(json!({
            "isPasswordSignInAllowed": res.allow_password_sign_in,
            "samlProviders": saml.iter().map(|p| json!({"_id": p.id, "name": p.name, "description": p.description})).collect::<Vec<_>>(),
            "oidcProviders": oidc.iter().map(|p| json!({"_id": p.id, "name": p.name, "description": p.description})).collect::<Vec<_>>(),
        })),
    )
        .into_response())
}

// StatusPage routes
pub(super) async fn handle_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    let kind = PrivateResourceKind::StatusPage;
    private_login_common(&state, kind, sp_id, data, &headers, &meta).await
}

pub(super) async fn handle_sp_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(sp_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_sp_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(sp_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_sp_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    let kind = PrivateResourceKind::StatusPage;
    private_forgot_password_common(&state, kind, sp_id, data, &client, &meta).await
}

pub(super) async fn handle_sp_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    private_reset_password_common(&state, PrivateResourceKind::StatusPage, sp_id, data, &meta).await
}

/// The status page `sp_id`, when it offers sign-in links
/// (`getMagicLinkRefusalFor`, #13939).
pub(super) async fn magic_link_status_page(
    state: &IdentityAppState,
    sp_id: &str,
    meta: &RequestMeta,
) -> Result<PrivateResourceDetails, AuthError> {
    let refused = |message: &str| AuthError::BadData(message.to_string());
    let details = state
        .store
        .find_private_resource_details(PrivateResourceKind::StatusPage, sp_id)
        .await?
        .filter(|d| !d.is_archived)
        .ok_or_else(|| refused("Status Page not found"))?;
    check_private_resource_ip(PrivateResourceKind::StatusPage, &details, meta)?;
    if !details.config.require_sign_in || details.has_master_password {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_NOT_AVAILABLE_MESSAGE));
    }
    if !details.config.allow_password_sign_in {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_SSO_REQUIRED_MESSAGE));
    }
    if !details.config.allow_magic_link_sign_in {
        return Err(refused(STATUS_PAGE_MAGIC_LINK_TURNED_OFF_MESSAGE));
    }
    Ok(details)
}

/// A sign-in link for the status page's private user at the address `data`
/// names, if there is one: its token goes into the email alone, and is kept
/// only as its hash, working for fifteen minutes. Only the newest works.
pub(super) async fn handle_sp_send_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let sp_id = status_page_id(data)?;
    let email = request_fields::email(data, "email")?;
    let details = magic_link_status_page(&state, sp_id, &meta).await?;
    let limits = &state.message_limits;
    let kind = MessageKind::StatusPageMagicLink;
    limits.assert_may_send(&client, kind, email).await?;
    let user = state
        .store
        .find_private_user_by_email(PrivateResourceKind::StatusPage, sp_id, email)
        .await?;
    if let Some(user) = user {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent =
                email_status_page_sign_in_link(&state, &details, &user.id, &meta.origin).await;
            sent.unwrap_or_else(|error| {
                tracing::error!(%error, "A private user's sign-in link was not sent.");
            });
        });
    }
    Ok(empty_success())
}

/// Emails the private user `user_id` of `details`' status page a link that
/// signs them in, asked for from `origin`.
pub(super) async fn email_status_page_sign_in_link(
    state: &IdentityAppState,
    details: &PrivateResourceDetails,
    user_id: &str,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let page = &details.config;
    let token = Uuid::new_v4().to_string();
    let token_hash = hash_link_token(&token, &state.config.encryption_secret);
    let expires_at = Utc::now() + ChronoDuration::minutes(MAGIC_LINK_EXPIRY_MINUTES);
    let (kind, link) = (PrivateResourceKind::StatusPage, PrivateUserLink::SignIn);
    let kept = state
        .store
        .keep_private_user_link(kind, user_id, link, &token_hash, expires_at)
        .await?;
    let Some(user) = kept else {
        return Ok(());
    };
    let base = page.public_url.trim_end_matches('/');
    let link = format!("{base}/magic-link-login/{token}");
    let subject = format!("Sign in to {}", page.name);
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ExtendedAccountMailKind::StatusPageMagicLink,
            to: user.email,
            subject,
            link: Some(link),
            home_url: Some(page.public_url.clone()),
            resource_name: Some(page.name.clone()),
            project_id: Some(page.project_id.clone()),
            origin: Some(asked_from(origin)),
            status_page_delivery: status_page_delivery(details),
            sso_projects: Vec::new(),
            has_more_sso_projects: false,
            sso_provider: None,
            language: None,
        })
        .await;
    Ok(())
}

/// Signs in the status page's private user whose live sign-in link `token`
/// is, spending it (`consumeMagicLinkToken`).
pub(super) async fn handle_sp_login_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(sp_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    if !is_hyphenated_uuid(&sp_id) {
        return Err(AuthError::BadData(
            "A valid Status Page ID is required.".to_string(),
        ));
    }
    let invalid = || AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string());
    let data = payload_data(&body);
    let token = field_str(data, "token")
        .filter(|token| is_hyphenated_uuid(token))
        .ok_or_else(invalid)?;
    magic_link_status_page(&state, &sp_id, &meta).await?;
    let token_hash = hash_link_token(token, &state.config.encryption_secret);
    let kind = PrivateResourceKind::StatusPage;
    let user = state
        .store
        .consume_private_user_magic_link(kind, &sp_id, &token_hash, Utc::now())
        .await?
        .ok_or_else(invalid)?;
    let signed_in = PrivateSignIn {
        sign_in: Some(SessionSignIn::simple(SignInMethod::SignInLink)),
        sso_binding: None,
        client: private_session_client(&headers, Some(data), &meta),
    };
    issue_private_session_response(&state, kind, &sp_id, &user, signed_in, false, &meta).await
}

pub(super) async fn handle_sp_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(sp_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::StatusPage,
        &sp_id,
        payload_data(&body),
        &headers,
        &meta,
    )
    .await
}

// Dashboard Private User routes
pub(super) async fn handle_dash_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(dash_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_login_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        payload_data(&body),
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_dash_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(dash_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_dash_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(dash_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_dash_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(dash_id)): Path<PathId>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Dashboard;
    let data = payload_data(&body);
    private_forgot_password_common(&state, kind, &dash_id, data, &client, &meta).await
}

pub(super) async fn handle_dash_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(dash_id)): Path<PathId>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    private_reset_password_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        data,
        &meta,
    )
    .await
}

pub(super) async fn handle_dash_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(dash_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::Dashboard,
        &dash_id,
        payload_data(&body),
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_dash_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(dash_id)): Path<PathId>,
) -> Result<Response, AuthError> {
    private_sign_in_methods_common(&state, PrivateResourceKind::Dashboard, &dash_id, &meta).await
}

// Form Private User routes
pub(super) async fn handle_form_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(form_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_login_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        payload_data(&body),
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_form_logout(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(form_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_logout_common(&state, PrivateResourceKind::Form, &form_id, &headers, &meta).await
}

pub(super) async fn handle_form_refresh(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(form_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    private_refresh_common(&state, PrivateResourceKind::Form, &form_id, &headers, &meta).await
}

pub(super) async fn handle_form_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(form_id)): Path<PathId>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let kind = PrivateResourceKind::Form;
    let data = payload_data(&body);
    private_forgot_password_common(&state, kind, &form_id, data, &client, &meta).await
}

pub(super) async fn handle_form_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(form_id)): Path<PathId>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    private_reset_password_common(&state, PrivateResourceKind::Form, &form_id, data, &meta).await
}

pub(super) async fn handle_form_exchange_code(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(form_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    private_exchange_code_common(
        &state,
        PrivateResourceKind::Form,
        &form_id,
        payload_data(&body),
        &headers,
        &meta,
    )
    .await
}

pub(super) async fn handle_form_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(form_id)): Path<PathId>,
) -> Result<Response, AuthError> {
    private_sign_in_methods_common(&state, PrivateResourceKind::Form, &form_id, &meta).await
}
