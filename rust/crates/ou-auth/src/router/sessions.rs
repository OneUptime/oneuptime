//! Token refresh, logout/IdP sign-out, sign-in methods discovery, reseller auth, mobile SSO exchange, and active session management.

use super::*;
use crate::request_origin::read_session_sign_in;
use ou_i18n::ServerTranslator;
use std::collections::HashSet;

/// Node's `/refresh-token`: the refresh token from its cookie, or else the
/// body's `refreshToken` (the mobile app's). Every refusal takes away every
/// cookie the request sent (`CookieUtil.removeAllCookies`) and ends the
/// session it names when there is one, for Node's reason. A session the
/// server's lengths have ended is ended where its person was last active,
/// and refused in Node's words for why (`SessionEndedException`); its
/// renewal keeps when its person was last active, as the refresh reports
/// it, and gives an access token that lives no longer than the session.
/// A renewal made again with the same token - by a second tab at the same
/// moment, or by a phone that never got the first answer - is given the
/// same refresh token as the first: refused, it took the first one's
/// cookies away too, and the person was signed out in every tab.
pub(super) async fn handle_refresh_token(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let body = body.map(|Json(body)| body).unwrap_or(Value::Null);
    let cookie_header = headers.get(http::header::COOKIE);
    let cookie_header = cookie_header.and_then(|v| v.to_str().ok());
    let removed = build_all_cookies_removal(cookie_header, meta.cookie_protocol);
    let refuse = |error: AuthError| Ok(attach_cookies(error.into_response(), &removed));
    let cookies = request_cookies(&headers);
    let cookie_token = cookies.get(cookie_names::USER_REFRESH_TOKEN);
    let body_token = body["refreshToken"].as_str();
    let refresh_token = cookie_token.map(String::as_str).filter(|t| !t.is_empty());
    let Some(refresh_token) = refresh_token.or(body_token).filter(|t| !t.is_empty()) else {
        let signed_out = "You are signed out. Please sign in again.";
        return refuse(AuthError::NotAuthenticated(signed_out.to_string()));
    };

    let store = &state.store;
    let Some(session) = store
        .find_live_session_by_refresh_token(refresh_token)
        .await?
    else {
        return refuse(ended_session_refusal(&state, refresh_token).await?);
    };
    let expired = || AuthError::NotAuthenticated(SESSION_EXPIRED_MESSAGE.to_string());
    if session.refresh_token_expires_at <= Utc::now() {
        store
            .end_session(&session.id, "Refresh token expired", None)
            .await?;
        return refuse(expired());
    }
    let Some(user) = store.find_user_by_id(&session.user_id).await? else {
        store
            .end_session(&session.id, "User not found", None)
            .await?;
        let gone = "Account no longer exists.";
        return refuse(AuthError::NotAuthenticated(gone.to_string()));
    };
    if user.is_blocked {
        store.end_session(&session.id, "User blocked", None).await?;
        let blocked = USER_BLOCKED_MESSAGE.to_string();
        return refuse(AuthError::NotAuthenticated(blocked));
    }
    // A project's own provider may not sign a master admin in ([`ProjectSsoSignInGate`]), so it
    // keeps none signed in either, whoever made them one and however. Whoever runs the provider
    // may hold the session: they are told that it ended, and not why.
    let sign_in = read_session_sign_in(session.additional_info.as_ref());
    if user.is_master_admin && sign_in.is_some_and(|sign_in| sign_in.sso_project_id.is_some()) {
        store
            .end_session(&session.id, "Made a master admin", None)
            .await?;
        return refuse(expired());
    }

    let lengths = state.session_lengths().await?;
    let now = Utc::now();
    let facts = SessionFacts::of(&session);
    let report = RenewalReport::read(&body);
    let last_active_at = match decide_renewal(&facts, lengths.as_ref(), &report, now) {
        Renewal::Ended {
            reason,
            last_active_at,
        } => {
            let revoked_reason = reason.revoked_reason();
            let ended_at = Some(last_active_at);
            store
                .end_session(&session.id, revoked_reason, ended_at)
                .await?;
            return refuse(AuthError::NotAuthenticated(reason.message().to_string()));
        }
        Renewal::Renewed { last_active_at } => last_active_at,
    };
    let device = extract_device_info(&headers, Some(&body));
    let renewal = SessionRenewal {
        last_active_at,
        reports_activity_while_in_use: body[REPORTS_ACTIVITY_WHILE_IN_USE_FIELD] == true,
        user_agent: headers
            .get(http::header::USER_AGENT)
            .and_then(|v| v.to_str().ok())
            .filter(|v| !v.is_empty())
            .map(ToString::to_string),
        ip_address: meta.client_ip.clone(),
        device_name: device.device_name,
        device_type: device.device_type,
        device_os: device.device_os,
        device_browser: device.device_browser,
    };
    let renewed = store
        .renew_session(&session.id, refresh_token, &renewal)
        .await?;
    let Some(session) = renewed else {
        return refuse(ended_session_refusal(&state, refresh_token).await?);
    };

    let renewed = SessionFacts::of(&session);
    let access_token_ttl = access_token_lifetime_in_seconds(&renewed, lengths.as_ref(), now);
    let access_token = JsonWebToken::sign_user_login_token(
        &state.config.token_signing_key,
        &UserSessionClaims {
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            timezone: user.timezone.clone(),
            is_master_admin: user.is_master_admin,
            is_global_login: session.is_global_login,
            session_id: session.id.clone(),
            signed_in_at: Some(session.created_at.timestamp_millis()),
            last_active_at: Some(session.last_active_at.timestamp_millis()),
        },
        access_token_ttl,
        None,
    )?;
    let refresh_ttl = (session.refresh_token_expires_at - Utc::now())
        .num_seconds()
        .max(60);
    let sign_out_token = JsonWebToken::sign_session_sign_out_token(
        &state.config.token_signing_key,
        &SessionSignOutClaims {
            user_id: user.id.clone(),
            session_id: session.id.clone(),
        },
        refresh_ttl,
        None,
    )?;
    let out_cookies = build_user_session_cookies(&UserSessionCookieInput {
        user_id: &user.id,
        email: &user.email,
        name: &user.name,
        timezone: user.timezone.as_deref(),
        is_master_admin: user.is_master_admin,
        profile_pic_id: user.profile_pic_id.as_deref(),
        access_token: &access_token,
        access_token_ttl_seconds: access_token_ttl,
        refresh_token: &session.refresh_token,
        refresh_token_ttl_seconds: refresh_ttl,
        sign_out_token: &sign_out_token,
        protocol: meta.cookie_protocol,
    });
    Ok(json_with_cookies(
        StatusCode::OK,
        session_tokens(&session, &access_token),
        &out_cookies,
    ))
}

/// What Node's refresh says when `refresh_token` names no live session
/// (`refuseEndedSession`): why the server's lengths ended it when they did
/// (`getSessionLengthEndReason`), or that it has expired.
pub(super) async fn ended_session_refusal(
    state: &IdentityAppState,
    refresh_token: &str,
) -> Result<AuthError, AuthError> {
    let revoked_reason = state.store.session_end_reason(refresh_token).await?;
    let reason = revoked_reason
        .as_deref()
        .and_then(SessionEndReason::from_revoked_reason);
    let message = reason.map_or(SESSION_EXPIRED_MESSAGE, SessionEndReason::message);
    Ok(AuthError::NotAuthenticated(message.to_string()))
}

/// What a refresh of a session that has ended is told
/// (`"Session expired. Please sign in again."`).
pub(super) const SESSION_EXPIRED_MESSAGE: &str = "Session expired. Please sign in again.";

/// Node's `/logout`: ends the session the request holds, and leaves the
/// browser none of the cookies it sent, whoever's they are. A session that
/// could not be ended is answered as a failure, its cookies gone all the
/// same: the next person on the browser is not signed in.
pub(super) async fn handle_logout(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: bytes::Bytes,
) -> Response {
    let cookie_header = headers.get(http::header::COOKIE);
    let cookie_header = cookie_header.and_then(|v| v.to_str().ok());
    let removed = build_all_cookies_removal(cookie_header, meta.cookie_protocol);
    // The phone app sends its refresh token in the body; a browser sends its
    // in a cookie, and any body or none.
    let body: Value = serde_json::from_slice(&body).unwrap_or(Value::Null);
    let signed_out_from = meta.client_ip.as_deref();
    let answer = match end_session_signed_out_of(&state, &headers, &body, signed_out_from).await {
        Ok(ended) => {
            let mut answer = json!({});
            // The OneUptime session has ended: the browser may now be sent on to the identity
            // provider to end its session there too (Node's `IdentityProviderSignOut`).
            if let Some(url) = identity_provider_sign_out_url(&state, ended).await {
                answer["identityProviderSignOutUrl"] = json!(url);
            }
            (StatusCode::OK, Json(answer)).into_response()
        }
        Err(error) => error.into_response(),
    };
    attach_cookies(answer, &removed)
}

/// Where a browser whose session a project's or the server's provider gave is sent, once that
/// session has ended, to sign out at the provider too (Node's
/// `IdentityProviderSignOut.getSignOutUrl`) - only while the provider is on and still asks to
/// sign people out of it. `None` otherwise, and whenever it cannot be worked out: the person is
/// signed out of OneUptime either way. What the session kept for it is forgotten then: the
/// session has ended.
pub(super) async fn identity_provider_sign_out_url(
    state: &IdentityAppState,
    ended: Option<UserSessionRecord>,
) -> Option<String> {
    let session = ended?;
    let url = match (session.oidc_sign_in, session.saml_sign_in) {
        (Some(sign_in), _) => oidc_sign_out_url(state, sign_in).await,
        (None, Some(sign_in)) => saml_sign_out_url(state, sign_in).await,
        (None, None) => return None,
    };
    if let Err(error) = state
        .store
        .forget_identity_provider_sign_out(&session.id)
        .await
    {
        tracing::warn!(%error, "What an ended session kept for its sign-out at its identity provider could not be forgotten.");
    }
    url
}

/// An OpenID Connect provider's `end_session_endpoint`, with the sign-in's ID token as
/// `id_token_hint`, the client OneUptime signs in as and the way back to OneUptime, while the
/// provider is on and asks for it (`IdentityProviderSignOut.getOidcSignOutUrl`).
pub(super) async fn oidc_sign_out_url(
    state: &IdentityAppState,
    sign_in: OidcSessionSignIn,
) -> Option<String> {
    let provider = state
        .store
        .find_oidc_provider_to_sign_out(&sign_in.provider_id)
        .await
        .ok()??;
    let is_global = sign_in.provider_type == GLOBAL_OIDC;
    if is_global != provider.owner_id.is_none()
        || !provider.is_enabled
        || !provider.sign_out_of_identity_provider
    {
        return None;
    }
    sign_in.sign_out_url(
        &provider.client_id,
        &post_logout_redirect_uri(&state.config.server_address()),
    )
}

/// A SAML provider's Sign Out URL with a `LogoutRequest` naming the person and their session,
/// signed with the installation's key, while the provider is on and asks for it
/// (`IdentityProviderSignOut.getSamlSignOutUrl`).
pub(super) async fn saml_sign_out_url(
    state: &IdentityAppState,
    sign_in: SamlSessionSignIn,
) -> Option<String> {
    let provider = state
        .store
        .find_saml_provider_to_sign_out(&sign_in.provider_id)
        .await
        .ok()??;
    let owner = provider.owner_id.clone();
    let is_global = sign_in.provider_type == "GlobalSSO";
    if is_global != owner.is_none() {
        return None;
    }
    let (provider, sign_out_url) =
        find_saml_provider_that_signs_out(state, &sign_in.provider_id, owner.as_deref())
            .await
            .ok()??;
    let sp = match owner.as_deref() {
        Some(project) => SamlServiceProvider::for_project_sso(
            state.config.protocol,
            &state.config.host,
            project,
            &provider.id,
        ),
        None => SamlServiceProvider::for_global_sso(
            state.config.protocol,
            &state.config.host,
            &provider.id,
        ),
    };
    let key = state.saml_signing_key().await.ok()??;
    SamlSingleLogout::build_logout_request_url(
        &sign_out_url,
        &sp.entity_id,
        &sign_in.provider_type,
        &sign_in.provider_id,
        &sign_in.name_id,
        sign_in.session_index.as_deref(),
        &key,
        Utc::now(),
    )
    .ok()
    .map(|(_, url)| url)
}

/// Ends the live session a sign-out holds, by the first of its credentials
/// that names one:
///
/// - its refresh token;
/// - its access token, expired or not, when a renewal whose answer never came
///   back gave the session another refresh token (#8592);
/// - the browser's sign-out cookie, once the access token's cookie is gone
///   too (#8638).
///
/// The session it ended, as it was read before it ended, for the sign-out at the identity
/// provider that gave it. The audit log names the address `signed_out_from`.
pub(super) async fn end_session_signed_out_of(
    state: &IdentityAppState,
    headers: &HeaderMap,
    body: &Value,
    signed_out_from: Option<&str>,
) -> Result<Option<UserSessionRecord>, AuthError> {
    let store = &state.store;
    let key = &state.config.token_signing_key;
    let cookies = request_cookies(headers);
    let cookie = |name: &str| cookies.get(name).map(String::as_str);
    let is_sent = |token: &&str| !token.is_empty();

    let refresh_token = cookie(cookie_names::USER_REFRESH_TOKEN).filter(is_sent);
    let refresh_token = refresh_token.or(body["refreshToken"].as_str().filter(is_sent));
    if let Some(refresh_token) = refresh_token {
        let session = store
            .find_live_session_by_refresh_token(refresh_token)
            .await?;
        if let Some(session) = session {
            let user = Some(session.user_id.as_str());
            let ended = store.revoke_session(&session.id, user, signed_out_from);
            if ended.await? {
                return Ok(Some(session));
            }
        }
    }
    // A session named by its id, read before it ends.
    let session_of = |session_id: String| async move {
        store.find_session_by_id(&session_id).await.ok().flatten()
    };

    let bearer = headers
        .get(http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|v| v.strip_prefix("Bearer "));
    if let Some(access_token) = bearer.or(cookie(cookie_names::USER_TOKEN)) {
        // Its signature says whose session it is; nothing else it says counts.
        let expired_too = DecodeOptions {
            accept_expired: true,
            now: None,
        };
        let purpose = JsonWebTokenPurpose::UserSession;
        let claims: Result<UserSessionClaims, _> =
            JsonWebToken::decode_typed(key, access_token, purpose, expired_too);
        if let Ok(claims) = claims {
            let user = Some(claims.user_id.as_str());
            let session = session_of(claims.session_id.clone()).await;
            let ended = store.revoke_session(&claims.session_id, user, signed_out_from);
            if ended.await? {
                return Ok(session);
            }
        }
    }

    if let Some(sign_out_token) = cookie(cookie_names::USER_SIGN_OUT) {
        let purpose = JsonWebTokenPurpose::UserSessionSignOut;
        let claims: Result<SessionSignOutClaims, _> =
            JsonWebToken::decode_typed(key, sign_out_token, purpose, DecodeOptions::default());
        if let Ok(claims) = claims {
            let user = Some(claims.user_id.as_str());
            let session = session_of(claims.session_id.clone()).await;
            let ended = store.revoke_session(&claims.session_id, user, signed_out_from);
            if ended.await? {
                return Ok(session);
            }
        }
    }
    Ok(None)
}

/// What every sign-in page asks first (`GET /sign-in-methods`,
/// `SsoSignInMethods.getSignInMethods`): whether the server requires single
/// sign-on, its enabled global providers by name, whether any project has
/// one (asked only while single sign-on is required), and which other ways
/// in are on. Never kept by a cache.
pub(super) async fn handle_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
) -> Result<Response, AuthError> {
    let settings = state.store.get_global_settings().await?;
    let is_sso_required = settings.is_sso_required;
    let saml = state.store.list_global_saml_providers().await?;
    let oidc = state.store.list_global_oidc_providers().await?;
    let mut providers = sign_in_providers("GlobalSSO", saml.iter().map(saml_row));
    providers.extend(sign_in_providers("GlobalOIDC", oidc.iter().map(oidc_row)));
    providers.sort_by(by_name);
    let has_project_sso_providers =
        is_sso_required && state.store.has_enabled_project_sso_providers().await?;
    let mut answer = Json(json!({
        "isSsoRequired": is_sso_required,
        "ssoProviders": providers,
        "hasProjectSsoProviders": has_project_sso_providers,
        "isMagicLinkLoginEnabled": !is_sso_required && !settings.disable_magic_link_login,
        "isGoogleSignInEnabled": state.config.google_sign_in.is_some(),
        "isMicrosoftSignInEnabled": state.config.microsoft_sign_in.is_some(),
        "isMobileSsoHandOffSupported": true,
    }))
    .into_response();
    message_page::set_no_cache_headers(&mut answer);
    Ok(answer)
}

/// A provider as a sign-in page lists it (`SsoSignInProvider`).
#[derive(Debug, Serialize)]
pub(super) struct SignInProvider {
    #[serde(rename = "type")]
    kind: &'static str,
    id: String,
    name: String,
    description: String,
}

/// A SAML provider's `_id`, name and description.
pub(super) fn saml_row(provider: &SamlProviderConfig) -> (&str, &str, &str) {
    (&provider.id, &provider.name, &provider.description)
}

/// An OIDC provider's `_id`, name and description.
pub(super) fn oidc_row(provider: &OidcProviderConfig) -> (&str, &str, &str) {
    (&provider.id, &provider.name, &provider.description)
}

/// Providers as a sign-in page lists them (`toProvider`), from the first
/// `LIMIT_PER_PROJECT` by ID that Node reads: the name and description
/// trimmed, and none without an ID or a name.
pub(super) fn sign_in_providers<'a>(
    kind: &'static str,
    rows: impl Iterator<Item = (&'a str, &'a str, &'a str)>,
) -> Vec<SignInProvider> {
    let mut rows: Vec<_> = rows.collect();
    rows.sort_by_key(|(id, _, _)| id.to_ascii_lowercase());
    rows.truncate(LIMIT_PER_PROJECT as usize);
    rows.into_iter()
        .map(|(id, name, description)| SignInProvider {
            kind,
            id: id.to_string(),
            name: js::trim(name).to_string(),
            description: js::trim(description).to_string(),
        })
        .filter(|provider| !provider.id.is_empty() && !provider.name.is_empty())
        .collect()
}

/// The order a sign-in page lists providers in (`byName`): by name as
/// `localeCompare` with base sensitivity orders it - case and accents
/// aside - then by type, then by ID.
pub(super) fn by_name(a: &SignInProvider, b: &SignInProvider) -> Ordering {
    collation_key(&a.name)
        .cmp(&collation_key(&b.name))
        .then_with(|| a.kind.cmp(b.kind))
        .then_with(|| a.id.cmp(&b.id))
}

/// White space, punctuation and symbols in the order ICU's root collation
/// gives the ASCII ones; they all come before digits, and digits before
/// letters.
pub(super) const ASCII_VARIABLE_ORDER: &[u8] = b"\t\n\x0b\x0c\r _-,;:!?.'\"()[]{}@*/\\&#%`^+<=>|~$";

/// What base-sensitivity collation compares of a name: each character's
/// kind and rank, a letter by its lower case without its accents. Beyond
/// ASCII, characters of a kind follow the ASCII ones by code point.
pub(super) fn collation_key(name: &str) -> Vec<(u8, u32)> {
    name.nfd()
        .filter(|ch| !is_combining_mark(*ch))
        .map(|ch| {
            let variable = u8::try_from(ch)
                .ok()
                .and_then(|byte| ASCII_VARIABLE_ORDER.iter().position(|&o| o == byte));
            match variable {
                Some(rank) => (0, rank as u32),
                None if ch.is_alphabetic() => (3, ch.to_lowercase().next().map_or(0, u32::from)),
                None if ch.is_numeric() => (2, u32::from(ch)),
                None => (1, u32::from(ch)),
            }
        })
        .collect()
}

/// The providers one project's sign-in page offers
/// (`GET /project-sign-in-methods/:projectId`,
/// `SsoSignInMethods.getProjectSignInMethods`): its own enabled ones, then
/// the enabled global ones that reach it, each group by name - only the one
/// its people must sign in through, when it names one. Never kept by a
/// cache.
pub(super) async fn handle_project_sign_in_methods(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(project_id)): Path<PathId>,
) -> Result<Response, AuthError> {
    let mut answer = project_sign_in_methods(&state, &project_id).await?;
    message_page::set_no_cache_headers(&mut answer);
    Ok(answer)
}

pub(super) async fn project_sign_in_methods(
    state: &IdentityAppState,
    project_id: &str,
) -> Result<Response, AuthError> {
    if !is_uuid(project_id) {
        return Ok(AuthError::BadData("Invalid project id.".to_string()).into_response());
    }
    // A project that is not there is thrown (`ProjectGoneException`).
    let Some(rule) = state.store.find_project_sign_in_rule(project_id).await? else {
        let gone = format!(
            "Project {} is not on this server any more, so nothing was changed or charged.",
            project_id.to_ascii_lowercase()
        );
        return Ok(AuthError::BadData(gone).into_thrown_response());
    };
    let providers = collect_project_sso_providers(state, project_id, Some(&rule)).await?;
    Ok(Json(json!({ "ssoProviders": providers })).into_response())
}

pub(super) async fn collect_project_sso_providers(
    state: &IdentityAppState,
    project_id: &str,
    rule: Option<&ProjectSignInRule>,
) -> Result<Vec<SignInProvider>, AuthError> {
    project_sso_providers_in(state.store.as_ref(), project_id, rule).await
}

/// Why somebody's sign-in is managed by single sign-on (Node's `SsoManagedBy`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SsoManagedBy {
    /// The server requires it of everybody but master admins.
    Server,
    /// Projects of theirs do, which require it and manage sign-in with it: their ids.
    Projects(Vec<String>),
}

/// The most providers, and projects, somebody's profile names (`MAX_SSO_PROVIDER_NAMES`,
/// `MAX_LOCAL_SIGN_IN_PROJECT_NAMES`), and the longest it shows a name.
const MAX_NAMES_ON_A_PROFILE: usize = 10;
const MAX_NAME_LENGTH_ON_A_PROFILE: usize = 100;

/// Names as somebody's profile lists them (`SignInManagementUtil.readNames`): trimmed and cut
/// to length, each once whatever its case, none empty, the first ten.
pub fn names_on_a_profile(names: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    names
        .into_iter()
        .map(|name| {
            let cut = js::trim(&name).chars().take(MAX_NAME_LENGTH_ON_A_PROFILE);
            cut.collect::<String>()
        })
        .filter(|name| !name.is_empty() && seen.insert(name.to_lowercase()))
        .take(MAX_NAMES_ON_A_PROFILE)
        .collect()
}

/// The names of the providers that sign somebody in (`getSignInManagement`'s
/// `ssoProviderNames`), as their profile lists them: the server's own that are on, or their
/// projects', from as many projects as it takes to name the most a profile names.
///
/// # Errors
///
/// When `store` cannot read them.
pub async fn managing_sso_provider_names(
    store: &dyn IdentityStore,
    managed_by: &SsoManagedBy,
) -> Result<Vec<String>, AuthError> {
    let projects = match managed_by {
        SsoManagedBy::Server => {
            return Ok(names_on_a_profile(
                instance_wide_sso_provider_names(store).await?,
            ))
        }
        SsoManagedBy::Projects(projects) => projects,
    };
    let mut names = Vec::new();
    for project in projects.iter().take(MAX_NAMES_ON_A_PROFILE) {
        names.extend(project_sso_provider_names(store, project).await?);
        names = names_on_a_profile(names);
        if names.len() >= MAX_NAMES_ON_A_PROFILE {
            break;
        }
    }
    Ok(names)
}

/// The names of the providers that sign people in to `project_id`, as its sign-in page
/// lists them (`SsoSignInMethods.getProjectSignInMethods(..).ssoProviders`): its own that
/// are on, then the server's that reach it, only the one it requires when it requires one.
/// None for a project that is not there.
async fn project_sso_provider_names(
    store: &dyn IdentityStore,
    project_id: &str,
) -> Result<Vec<String>, AuthError> {
    let Some(rule) = store.find_project_sign_in_rule(project_id).await? else {
        return Ok(Vec::new());
    };
    let providers = project_sso_providers_in(store, project_id, Some(&rule)).await?;
    Ok(providers
        .into_iter()
        .map(|provider| provider.name)
        .collect())
}

/// The names of the server's own providers that are on, as the sign-in page lists them
/// while the server requires single sign-on (`SsoSignInMethods.getInstanceWideProviders`).
async fn instance_wide_sso_provider_names(
    store: &dyn IdentityStore,
) -> Result<Vec<String>, AuthError> {
    let saml = store.list_global_saml_providers().await?;
    let oidc = store.list_global_oidc_providers().await?;
    let mut providers = sign_in_providers("GlobalSSO", saml.iter().map(saml_row));
    providers.extend(sign_in_providers("GlobalOIDC", oidc.iter().map(oidc_row)));
    providers.sort_by(by_name);
    Ok(providers
        .into_iter()
        .map(|provider| provider.name)
        .collect())
}

pub(super) async fn project_sso_providers_in(
    store: &dyn IdentityStore,
    project_id: &str,
    rule: Option<&ProjectSignInRule>,
) -> Result<Vec<SignInProvider>, AuthError> {
    let own_saml = store.list_scoped_saml_providers(project_id).await?;
    let own_oidc = store.list_scoped_oidc_providers(project_id).await?;
    let global_saml = store.list_global_saml_providers().await?;
    let global_oidc = store.list_global_oidc_providers().await?;
    let kept = store
        .list_global_providers_kept_to_attached_projects()
        .await?;
    // `doesProviderGovernProject`: a provider with no attachment rows
    // reaches every project; one with rows, the projects attached and on.
    let reaches = |id: &str, attachments: &[GlobalSsoAttachment]| {
        !kept.contains(id)
            || attachments.is_empty()
            || attachments
                .iter()
                .any(|a| a.is_enabled && a.project_id.eq_ignore_ascii_case(project_id))
    };
    let required_provider = rule.and_then(|r| r.required_provider_id.as_deref());
    let keep = |mut providers: Vec<SignInProvider>| {
        if let Some(required) = required_provider {
            providers.retain(|provider| provider.id.eq_ignore_ascii_case(required));
        }
        providers.sort_by(by_name);
        providers
    };
    let mut own = sign_in_providers("ProjectSSO", own_saml.iter().map(saml_row));
    own.extend(sign_in_providers(
        "ProjectOIDC",
        own_oidc.iter().map(oidc_row),
    ));
    let reaching_saml = global_saml
        .iter()
        .filter(|p| reaches(&p.id, &p.global_attachments));
    let reaching_oidc = global_oidc
        .iter()
        .filter(|p| reaches(&p.id, &p.global_attachments));
    let mut global = sign_in_providers("GlobalSSO", reaching_saml.map(saml_row));
    global.extend(sign_in_providers("GlobalOIDC", reaching_oidc.map(oidc_row)));
    let mut providers = keep(own);
    providers.extend(keep(global));
    Ok(providers)
}

/// Whether `text` is a UUID as `ObjectID.isValidUUID` reads one: 8, 4, 4,
/// 4 and 12 hexadecimal digits, joined by hyphens, either case.
pub(super) fn is_uuid(text: &str) -> bool {
    let groups: Vec<&str> = text.split('-').collect();
    groups.len() == 5
        && groups
            .iter()
            .zip([8, 4, 4, 4, 12])
            .all(|(group, len)| group.len() == len && group.bytes().all(|b| b.is_ascii_hexdigit()))
}

/// `POST /send-sso-sign-in-links` (`SsoSignInLinks.ts`, #13904): emails an
/// account the SSO sign-in links of the organizations it has joined (accepted
/// memberships only) whose own SAML or OIDC providers are enabled. Lookups and
/// delivery run in the background after the answer so every address receives
/// the same `200 OK {}` response.
pub(super) async fn handle_send_sso_sign_in_links(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, ThrownRefusal> {
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let email = request_fields::email(payload_data(&body), "email")?;
    if state
        .store
        .is_email_known_not_set_up()
        .await
        .unwrap_or(false)
    {
        let refusal = SSO_SIGN_IN_LINKS_CANNOT_BE_EMAILED_MESSAGE.to_string();
        return Err(AuthError::BadData(refusal).into());
    }
    // Counted before anything is looked up, whether or not the address has
    // an account, so a refusal says nothing about one.
    state
        .message_limits
        .assert_may_send(&client, MessageKind::SsoSignInLinks, email)
        .await?;
    let email_owned = email.to_string();
    let origin = meta.origin;
    let state_bg = state.clone();
    state.after_answer.run(async move {
        send_sso_sign_in_links_in_background(&state_bg, &email_owned, &origin).await;
    });
    Ok(empty_success())
}

pub(super) async fn send_sso_sign_in_links_in_background(
    state: &IdentityAppState,
    email: &str,
    origin: &RequestOrigin,
) {
    let user = match state.store.find_user_by_email(email).await {
        Ok(Some(user)) if !user.is_blocked && !user.is_master_admin => user,
        Ok(_) => return,
        Err(error) => {
            tracing::error!(%error, "The SSO sign-in links were not emailed: the account could not be read.");
            return;
        }
    };
    let max_projects = invitation_sso_sign_in::MAX_EMAILED_SSO_PROJECTS;
    let mut projects = match state
        .store
        .find_user_sso_projects(&user.id, max_projects + 1)
        .await
    {
        Ok(projects) => projects,
        Err(error) => {
            tracing::error!(user_id = %user.id, %error, "The SSO sign-in links were not emailed: projects could not be read.");
            return;
        }
    };
    if projects.is_empty() {
        return;
    }
    let reader = EmailReader {
        language: user.language.as_deref(),
        ..user.email_reader()
    };
    let origin = RequestOriginEmailVars::written_for(reader, Some(origin), Utc::now());
    let subject = ServerTranslator::plain(user.language.as_deref()).translate_template(
        "Your {{product}} SSO sign-in links",
        &[("product", PRODUCT_NAME)],
    );
    let has_more = projects.len() > max_projects;
    projects.truncate(max_projects);
    let server = state.config.server_address();
    let sso_projects: Vec<SsoSignInProjectLink> = projects
        .into_iter()
        .map(|p| SsoSignInProjectLink {
            project_name: p.project_name.trim().to_string(),
            sign_in_url: format!("{server}/accounts/sso/{}", p.project_id),
        })
        .collect();
    state
        .mailer
        .send_extended(ExtendedAccountMail {
            kind: ExtendedAccountMailKind::SsoSignInLinks,
            to: user.email,
            subject,
            link: None,
            home_url: None,
            resource_name: None,
            project_id: None,
            origin: Some(origin),
            status_page_delivery: None,
            sso_projects,
            has_more_sso_projects: has_more,
            sso_provider: None,
            language: user.language,
        })
        .await;
}

/// Node's `Reseller.ts`: a reseller partner signs in with the username and
/// password OneUptime staff set for it, and gets a short-lived token (1 hour)
/// bound to its current credential hash, as `access`. Every wrong answer is the
/// same refusal; legacy plaintext rows are upgraded to scrypt on login.
pub(super) async fn handle_reseller_auth(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(reseller_id)): Path<PathId>,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    const REFUSED: &str = "Reseller not found or username and password is incorrect";
    const RESELLER_TOKEN_LIFETIME_SECONDS: i64 = 60 * 60;
    let present = |key: &str| field_str(&body, key).filter(|s| !s.trim().is_empty());
    let username =
        present("username").ok_or_else(|| AuthError::BadData("Username not found".to_string()))?;
    let password =
        present("password").ok_or_else(|| AuthError::BadData("Password not found".to_string()))?;
    let reseller = state
        .store
        .find_reseller(&reseller_id)
        .await?
        .filter(|r| r.username == username && !r.password.is_empty())
        .ok_or_else(|| AuthError::BadData(REFUSED.to_string()))?;
    let (matched, needs_upgrade) = PasswordHash::verify_reseller_password(
        password,
        &reseller.password,
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    if !matched {
        return Err(AuthError::BadData(REFUSED.to_string()));
    }
    let mut effective_password = reseller.password;
    if needs_upgrade {
        if let Ok(hashed) =
            PasswordHash::hash_reseller_password(password, &state.config.encryption_secret)
        {
            if state
                .store
                .update_reseller_password(&reseller.id, &hashed)
                .await
                .is_ok()
            {
                effective_password = hashed;
            }
        }
    }
    let pwv = ou_crypto::credential_version_tag(
        state.config.token_signing_key.active_key(),
        "reseller-password-v1",
        &reseller.id,
        &effective_password,
    );
    let token = JsonWebToken::sign_reseller_token(
        &state.config.token_signing_key,
        &ResellerClaims {
            reseller_id: reseller.id,
            pwv: Some(pwv),
        },
        RESELLER_TOKEN_LIFETIME_SECONDS,
        None,
    )?;
    Ok((StatusCode::OK, Json(json!({ "access": token }))).into_response())
}

pub(super) async fn handle_mobile_sso_exchange(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Result<Response, ThrownRefusal> {
    // One that is not whole says no more than one that has expired.
    let req: MobileSsoExchangeRequest = serde_json::from_value(body)
        .map_err(|_| AuthError::BadData(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE.to_string()))?;
    let sign_in =
        MobileSsoHandOff::exchange_authorization_code(state.challenges.as_ref(), &req).await?;
    Ok((StatusCode::OK, Json(sign_in)).into_response())
}

// ============================================================================
// 2. Active Session Management (`/sessions`, `/sessions/revoke-others`, `/sessions/{id}/revoke`)
// ============================================================================

pub(super) fn to_public_session_json(
    session: &UserSessionRecord,
    current_session_id: &str,
) -> Value {
    let parsed = session
        .user_agent
        .as_deref()
        .map(|ua| UserAgentDevice::read(Some(ua), None))
        .unwrap_or_default();
    let parsed_browser = parsed
        .browser
        .map(|browser| match parsed.browser_version.as_deref() {
            Some(version) => format!("{browser} {version}"),
            None => browser.to_string(),
        })
        .or_else(|| parsed.program.map(ToString::to_string));

    let device_type = session
        .device_type
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| parsed.device_kind.map(|k| k.as_lower_str().to_string()));
    let device_os = session
        .device_os
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| parsed.operating_system.map(|os| os.as_str().to_string()));
    let device_browser = session
        .device_browser
        .as_deref()
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or(parsed_browser);

    let is_current_session = session.id.eq_ignore_ascii_case(current_session_id);

    json!({
        "id": session.id,
        "deviceName": session.device_name.as_deref().filter(|s| !s.is_empty()),
        "deviceType": device_type,
        "deviceOS": device_os,
        "deviceBrowser": device_browser,
        "ipAddress": session.ip_address.as_deref().filter(|s| !s.is_empty()),
        "lastActiveAt": session.last_active_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "createdAt": session.created_at.to_rfc3339_opts(SecondsFormat::Millis, true),
        "isCurrentSession": is_current_session,
    })
}

pub(super) async fn handle_list_sessions(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    let mut sessions = state.store.list_user_sessions(&user.id).await?;
    sessions.sort_by(|first, second| {
        let first_current = first.id.eq_ignore_ascii_case(&current.id);
        let second_current = second.id.eq_ignore_ascii_case(&current.id);
        if first_current != second_current {
            return if first_current {
                Ordering::Less
            } else {
                Ordering::Greater
            };
        }
        second.last_active_at.cmp(&first.last_active_at)
    });
    let list: Vec<Value> = sessions
        .iter()
        .map(|s| to_public_session_json(s, &current.id))
        .collect();
    Ok(never_cached(
        (StatusCode::OK, Json(json!({ "sessions": list }))).into_response(),
    ))
}

pub(super) async fn handle_revoke_other_sessions(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    let revoked = state
        .store
        .revoke_other_sessions(&user.id, &current.id, meta.client_ip.as_deref())
        .await?;
    Ok(never_cached(
        (StatusCode::OK, Json(json!({ "revokedCount": revoked }))).into_response(),
    ))
}

pub(super) async fn handle_revoke_session(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Path(PathId(session_id)): Path<PathId>,
) -> Result<Response, AuthError> {
    let (user, current) = authenticate_session(&state, &headers).await?;
    if !is_hyphenated_uuid(&session_id) {
        return Err(AuthError::BadData(
            "The session ID is not valid.".to_string(),
        ));
    }
    let revoked = state
        .store
        .revoke_session(&session_id, Some(&user.id), meta.client_ip.as_deref())
        .await?;
    if !revoked {
        return Err(AuthError::NotFound("Session not found.".to_string()));
    }
    let is_current_session = session_id.eq_ignore_ascii_case(&current.id);
    Ok(never_cached(
        (
            StatusCode::OK,
            Json(json!({ "revoked": true, "isCurrentSession": is_current_session })),
        )
            .into_response(),
    ))
}
