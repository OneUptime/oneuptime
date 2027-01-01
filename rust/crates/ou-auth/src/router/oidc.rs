//! All 5 OIDC scopes (start and callback) and shared Project/Global SSO completion helpers.

use super::*;

// ============================================================================
// 5. All 5 OIDC Scopes (Start & Callback)
// ============================================================================

pub(super) async fn start_oidc_redirect(
    state: &IdentityAppState,
    scope: OidcScope,
    provider: &OidcProviderConfig,
    redirect_uri: &str,
    query: &HashMap<String, String>,
    cookie_protocol: HttpProtocol,
) -> Result<Response, AuthError> {
    // Node keeps no authorization endpoint: it reads the provider's
    // discovery document for it each time (`Issuer.discover`).
    let endpoint = if provider.authorization_endpoint.is_empty() {
        let fetcher = state.oidc_fetcher.as_ref();
        let answer = fetch_oidc_discovery(fetcher, &provider.discovery_url)
            .await
            .map_err(|error| provider_not_reached(&provider.id, &error))?;
        let discovery = read_oidc_discovery(&answer)?;
        // Nobody is sent to a provider that could sign nobody in.
        usable_id_token_algorithms(&discovery)?;
        discovery.authorization_endpoint
    } else {
        provider.authorization_endpoint.clone()
    };
    let params = OidcAuthParameters::generate();
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let is_again = is_sign_in_again_requested(query) && !is_mobile;
    let mobile_flow_id = match start_provider_mobile_flow(state, query, is_mobile).await {
        Ok(id) => id,
        Err(resp) => return Ok(resp),
    };

    let payload = OidcStateCookiePayload {
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_verifier: params.code_verifier.clone(),
        is_mobile,
        mobile_flow_id,
        sign_in_again_requested_at: is_again.then(|| Utc::now().timestamp_millis()),
    };
    let key = &state.config.token_signing_key;
    let state_cookie =
        build_oidc_state_cookie(key, scope, &provider.id, &payload, cookie_protocol, None)?;

    let auth_url = build_oidc_authorization_url(
        &endpoint,
        &provider.client_id,
        redirect_uri,
        provider.asked_scopes(),
        &params,
        is_again,
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

/// What somebody who is about to sign in reads when the provider `provider_id` could not be asked
/// for its discovery document. Why is for the server's administrator, in the log: it may name
/// addresses of the server's own network.
fn provider_not_reached(provider_id: &str, error: &AuthError) -> AuthError {
    tracing::warn!(provider_id, %error, "An OpenID Connect provider could not be reached.");
    AuthError::ServiceUnavailable(OIDC_PROVIDER_NOT_REACHED_MESSAGE.to_string())
}

const OIDC_PROVIDER_NOT_REACHED_MESSAGE: &str = "OneUptime could not reach this OpenID Connect provider, so nobody can sign in through it right now. Try again in a few minutes. If it keeps failing, ask your administrator to check the provider's Discovery URL.";

/// The login session an OIDC callback's browser brings - its signed state
/// cookie, read before anything else is (`OIDC.ts`) - or why there is none.
pub(super) fn read_oidc_login_session(
    state: &IdentityAppState,
    scope: OidcScope,
    provider_id: &str,
    headers: &HeaderMap,
) -> Result<OidcStateCookiePayload, AuthError> {
    let cookies = request_cookies(headers);
    let cookie = cookies
        .get(&scope.state_cookie_name(provider_id))
        .ok_or_else(|| AuthError::BadData(scope.session_expired_message().to_string()))?;
    verify_oidc_state_cookie(&state.config.token_signing_key, cookie, None)
        .map_err(|_| AuthError::BadData(scope.session_invalid_message().to_string()))
}

/// `answer`, taking `cookies` away: a callback's login session is gone once
/// it is read, whatever the callback answers (`CookieUtil.removeCookie`).
pub(super) fn forgetting(answer: Result<Response, AuthError>, cookies: &[BuiltCookie]) -> Response {
    attach_cookies(answer.unwrap_or_else(IntoResponse::into_response), cookies)
}

/// The cookie that takes the login session of `scope`'s `provider_id` away.
pub(super) fn login_session_removal(
    scope: OidcScope,
    provider_id: &str,
    cookie_protocol: HttpProtocol,
) -> BuiltCookie {
    let name = scope.state_cookie_name(provider_id);
    BuiltCookie::removal(name, "/", cookie_protocol, false)
}

/// The cookie that takes away what a sign-in the mobile app started left in the phone's browser:
/// once it is read, a later sign-in through `provider_id` there is the browser's own, and is not
/// sent to the app (`clearMobileSsoIntentCookie`).
pub(super) fn mobile_intent_removal(
    provider_id: &str,
    cookie_protocol: HttpProtocol,
) -> BuiltCookie {
    let name = MobileSsoHandOff::intent_cookie_name(provider_id);
    BuiltCookie::removal(name, "/", cookie_protocol, false)
}

/// Whether an OIDC provider has what an exchange needs: its Discovery URL,
/// Issuer URL, client ID and client secret.
pub(super) fn is_oidc_provider_complete(provider: &OidcProviderConfig) -> bool {
    [
        &provider.discovery_url,
        &provider.issuer_url,
        &provider.client_id,
        &provider.client_secret,
    ]
    .iter()
    .all(|part| !part.is_empty())
}

/// The person an OIDC callback signs in, its login session read: the
/// provider complete, the state and code the provider sent back those of
/// this sign-in, the token exchanged and from the configured issuer
/// (`OIDCUtil.exchangeCodeAndValidate`).
pub(super) async fn exchange_oidc_code(
    state: &IdentityAppState,
    scope: OidcScope,
    provider: &OidcProviderConfig,
    redirect_uri: &str,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
) -> Result<crate::oidc::OidcCallbackOutcome, AuthError> {
    if !is_oidc_provider_complete(provider) {
        return Err(AuthError::BadData(
            scope.provider_incomplete_message().to_string(),
        ));
    }
    // openid-client's own checks of the provider's answer, which Node
    // answers as any exchange that failed.
    let returned_state = query.get("state").map(String::as_str).unwrap_or_default();
    let code = query.get("code").map(String::as_str).unwrap_or_default();
    if !bool::from(stored.state.as_bytes().ct_eq(returned_state.as_bytes())) || code.is_empty() {
        let why = "The provider's answer has not this sign-in's state, or no code.";
        return Err(oidc_exchange_refusal(AuthError::BadData(why.to_string())));
    }

    let name_claim = state.store.find_oidc_name_claim(&provider.id).await?;
    let returned_iss = query.get("iss").map(String::as_str);
    let outcome = complete_oidc_code_exchange_with_name_claim(
        state.oidc_fetcher.as_ref(),
        &provider.discovery_url,
        &provider.client_id,
        &provider.client_secret,
        redirect_uri,
        code,
        &stored.code_verifier,
        &stored.nonce,
        provider.email_claim_name(),
        name_claim.as_deref(),
        returned_iss,
        None,
    )
    .await
    .map_err(oidc_exchange_refusal)?;
    // The token names its discovery document's issuer; OIDC.ts holds it to
    // the one the provider's administrator configured too, as written.
    if outcome.issuer != provider.issuer_url {
        let expected = &provider.issuer_url;
        let got = &outcome.issuer;
        return Err(AuthError::BadData(format!(
            "OIDC issuer mismatch. Expected {expected} but got {got}"
        )));
    }

    Ok(outcome)
}

/// An address the provider has not said it verified signs nobody in
/// (`OidcEmailVerificationGate.refuseUnverifiedAddress`): the mobile app is
/// sent back the reason, a browser shown the page that says it. A project's
/// and a server-wide provider's sign-ins ask it. The account at the address,
/// when there is one, has the attempt (`sign_in`) in its audit logs, after
/// the answer.
pub(super) async fn refuse_unverified_address(
    state: &IdentityAppState,
    outcome: &crate::oidc::OidcCallbackOutcome,
    is_mobile: bool,
    sign_in: AttemptedSignIn,
    origin: &RequestOrigin,
) -> Option<Result<Response, AuthError>> {
    let refusal = OidcEmailVerificationGate::check(outcome.email_verification)?;
    // Read for every address, whether an account has it or not: the answer, and how long it
    // takes, say nothing of the account.
    match state.store.find_user_by_email(&outcome.email).await {
        Ok(Some(account)) => {
            let reason = SignInFailureReason::EmailNotVerified;
            state.record_failed_sign_in(&account.id, reason, sign_in, origin);
        }
        Ok(None) => {}
        Err(error) => return Some(Err(error)),
    }
    if is_mobile {
        let back = MobileSsoHandOff::build_error_url(refusal.error, Some(refusal.message));
        return Some(found(&back));
    }
    Some(Ok(message_page::response(refusal.title, refusal.message)))
}

/// What a visitor is told of an OIDC exchange that failed: OIDCUtil's own
/// refusals about the answer, in its words, and anything openid-client
/// refuses - discovery, the token endpoint, the ID token - as Node tells
/// it, with the detail logged rather than shown.
pub(super) fn oidc_exchange_refusal(error: AuthError) -> AuthError {
    match error {
        AuthError::BadData(message) if message.starts_with(OIDC_RESPONSE_REFUSAL) => {
            AuthError::BadData(message)
        }
        error => {
            tracing::error!(%error, "OIDC token exchange or validation failed.");
            AuthError::BadData(
                "OIDC token exchange or validation failed. Please contact your administrator."
                    .to_string(),
            )
        }
    }
}

/// `GET /service-provider-login-oidc?email=`: the discovery by email, of
/// OIDC providers (`ProjectSsoDiscovery.findOidcProviders`).
pub(super) async fn handle_project_oidc_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    discover_project_providers(&state, &query, DiscoveredProtocol::Oidc).await
}

pub(super) async fn handle_project_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id.as_str()) && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "OIDC Config not found");
    };
    assert_oidc_provider_startable(OidcScope::Project, &provider)?;
    let cb = format!(
        "{}/oidc-callback/{project_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Project,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /oidc-callback/{projectId}/{projectOidcId}` (`OIDC.ts`).
pub(super) async fn handle_project_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((PathId(project_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Project;
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let signed_in = sign_in_with_project_oidc(
        &state,
        &project_id,
        &provider_id,
        &headers,
        &meta,
        &query,
        &stored,
    )
    .await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

/// The rest of a project's OIDC callback, its login session read.
pub(super) async fn sign_in_with_project_oidc(
    state: &IdentityAppState,
    project_id: &str,
    provider_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Project;
    let provider = state
        .store
        .find_oidc_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.as_deref() == Some(project_id) && p.is_enabled)
        .ok_or_else(|| AuthError::BadData(scope.provider_not_found_message().to_string()))?;
    let cb = format!(
        "{}/oidc-callback/{project_id}/{provider_id}",
        state.config.identity_address()
    );
    let outcome = exchange_oidc_code(state, scope, &provider, &cb, query, stored).await?;
    let project = Uuid::parse_str(project_id).ok();
    let sign_in = AttemptedSignIn::through(
        SignInMethod::OpenIdConnect,
        Some(provider.name.as_str()),
        project,
    );
    let refused =
        refuse_unverified_address(state, &outcome, stored.is_mobile, sign_in, &meta.origin);
    if let Some(refused) = refused.await {
        return refused;
    }
    let now = Utc::now();
    let resolved_provider_id = provider.id.as_str();
    let resolved_project_id = provider.owner_id.as_deref().unwrap_or(project_id);
    let sign_in_again = sign_in_again_outcome(
        ("project OpenID Connect provider", resolved_provider_id),
        read_state_requested_at(stored.sign_in_again_requested_at, now),
        outcome.auth_time,
        now,
    );
    let provider_sign_in = oidc_sign_in_for_sign_out(
        &provider,
        PROJECT_OIDC,
        resolved_provider_id,
        &outcome,
        stored.is_mobile,
    );
    complete_project_sso_login(
        state,
        ProjectSsoCompletion {
            project_id: resolved_project_id,
            provider: &ProviderToConfirm::from(&provider),
            provider_type: PROJECT_OIDC,
            default_team_ids: &provider.default_team_ids,
            email: &outcome.email,
            name: outcome.name.as_deref(),
            object_id: None,
            headers,
            meta,
            relay_state: None,
            oidc_mobile_flow: stored.is_mobile.then_some(stored.mobile_flow_id.as_deref()),
            provider_sign_in,
            sign_in_again,
        },
    )
    .await
}

/// The enabled global OIDC providers a sign-in page offers
/// (`GET /global-oidc/service-provider-login`).
pub(super) async fn handle_global_oidc_sp_login(
    State(state): State<Arc<IdentityAppState>>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let providers = state.store.list_global_oidc_providers().await?;
    let listed = providers
        .iter()
        .map(|p| (p.id.as_str(), p.name.as_str(), p.description.as_str()));
    Ok(global_provider_list(&query, listed))
}

pub(super) async fn handle_global_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path(PathId(provider_id)): Path<PathId>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let provider = state
        .store
        .find_oidc_provider(&provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        return gone_provider(&state, &query, "Global OIDC Config not found");
    };
    assert_oidc_provider_startable(OidcScope::Global, &provider)?;
    let cb = format!(
        "{}/global-oidc-callback/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(
        &state,
        OidcScope::Global,
        &provider,
        &cb,
        &query,
        meta.cookie_protocol,
    )
    .await
}

/// `GET /global-oidc-callback/{globalOidcId}` (`GlobalOIDC.ts`). A sign-in
/// the mobile app started is sent back to the app, whatever stops it before
/// anyone is signed in.
pub(super) async fn handle_global_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path(PathId(provider_id)): Path<PathId>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Global;
    let cookies = request_cookies(&headers);
    let intent = cookies.get(&MobileSsoHandOff::intent_cookie_name(&provider_id));
    let is_mobile = is_mobile_sso_request(&query, &Value::Null, intent.map(String::as_str));
    let stored = match read_oidc_login_session(&state, scope, &provider_id, &headers) {
        Ok(stored) => stored,
        Err(refusal) => {
            let for_the_app = if cookies.contains_key(&scope.state_cookie_name(&provider_id)) {
                ("login_session_invalid", LOGIN_SESSION_INVALID_FOR_THE_APP)
            } else {
                ("login_session_expired", LOGIN_SESSION_EXPIRED_FOR_THE_APP)
            };
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    let is_mobile = is_mobile || stored.is_mobile;
    let signed_in = sign_in_with_global_oidc(
        &state,
        &provider_id,
        &headers,
        &meta,
        &query,
        &stored,
        is_mobile,
    )
    .await;
    let intent_removal = mobile_intent_removal(&provider_id, meta.cookie_protocol);
    let session_removal = login_session_removal(scope, &provider_id, meta.cookie_protocol);
    Ok(forgetting(signed_in, &[session_removal, intent_removal]))
}

/// What the mobile app is told when a global OIDC sign-in it started has
/// no login session...
pub(super) const LOGIN_SESSION_EXPIRED_FOR_THE_APP: &str =
    "Your sign-in session expired. Please try signing in again.";
/// ...or one this server cannot read...
pub(super) const LOGIN_SESSION_INVALID_FOR_THE_APP: &str =
    "Your sign-in session is no longer valid. Please try signing in again.";
/// ...the provider declined it, saying nothing of why...
pub(super) const DECLINED_FOR_THE_APP: &str =
    "Your identity provider declined the sign-in request.";
/// ...the provider lacks what it needs...
pub(super) const PROVIDER_INCOMPLETE_FOR_THE_APP: &str =
    "This SSO provider is not fully configured. Please contact your administrator.";
/// ...or the exchange with it failed.
pub(super) const EXCHANGE_FAILED_FOR_THE_APP: &str =
    "We could not complete the exchange with your identity provider. Please try again.";

/// The rest of a global OIDC callback, its login session read.
pub(super) async fn sign_in_with_global_oidc(
    state: &IdentityAppState,
    provider_id: &str,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
    is_mobile: bool,
) -> Result<Response, AuthError> {
    let scope = OidcScope::Global;
    // The provider declined the sign-in: the person is told, in its words
    // where it gave some.
    if let Some(error) = query.get("error").filter(|error| !error.is_empty()) {
        let description = query
            .get("error_description")
            .filter(|said| !said.is_empty());
        if is_mobile {
            let said = description.map_or(DECLINED_FOR_THE_APP, String::as_str);
            return found(&MobileSsoHandOff::build_error_url(error, Some(said)));
        }
        let declined = "Your identity provider declined the sign-in request. Please try again or contact your administrator.";
        let said = description.map_or(declined, String::as_str);
        return Ok(message_page::response("Sign in was declined.", said));
    }
    let provider = state
        .store
        .find_oidc_provider(provider_id)
        .await?
        .filter(|p| p.owner_id.is_none() && p.is_enabled);
    let Some(provider) = provider else {
        let for_the_app = ("provider_unavailable", PROVIDER_UNAVAILABLE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, scope.provider_not_found_message());
    };
    if !is_oidc_provider_complete(&provider) {
        let for_the_app = ("provider_misconfigured", PROVIDER_INCOMPLETE_FOR_THE_APP);
        return refuse_sign_in(is_mobile, for_the_app, scope.provider_incomplete_message());
    }
    let cb = format!(
        "{}/global-oidc-callback/{provider_id}",
        state.config.identity_address()
    );
    let outcome = match exchange_oidc_code(state, scope, &provider, &cb, query, stored).await {
        Ok(outcome) => outcome,
        Err(refusal) => {
            let for_the_app = ("token_exchange_failed", EXCHANGE_FAILED_FOR_THE_APP);
            return send_back_to_app_or(is_mobile, for_the_app, refusal);
        }
    };
    let sign_in = AttemptedSignIn::through(
        SignInMethod::OpenIdConnect,
        Some(provider.name.as_str()),
        None,
    );
    let refused = refuse_unverified_address(state, &outcome, is_mobile, sign_in, &meta.origin);
    if let Some(refused) = refused.await {
        return refused;
    }
    let now = Utc::now();
    let resolved_provider_id = provider.id.as_str();
    let sign_in_again = sign_in_again_outcome(
        ("Global OpenID Connect provider", resolved_provider_id),
        read_state_requested_at(stored.sign_in_again_requested_at, now),
        outcome.auth_time,
        now,
    );
    let provider_sign_in = oidc_sign_in_for_sign_out(
        &provider,
        GLOBAL_OIDC,
        resolved_provider_id,
        &outcome,
        is_mobile,
    );
    complete_global_sso_login(
        state,
        GlobalSsoCompletion {
            provider_id: resolved_provider_id,
            provider_name: &provider.name,
            provider_type: GLOBAL_OIDC,
            disable_sign_up_with_sso: provider.disable_sign_up_with_sso,
            attachments: &provider.global_attachments,
            email: &outcome.email,
            name: outcome.name.as_deref(),
            headers,
            meta,
            relay_state: None,
            oidc_mobile_flow: is_mobile.then_some(stored.mobile_flow_id.as_deref()),
            provider_sign_in,
            sign_in_again,
        },
    )
    .await
}

pub(super) async fn handle_status_page_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(status_page_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let scope = OidcScope::StatusPage;
    let provider = private_oidc_provider(&state, scope, &status_page_id, &provider_id).await?;
    sign_in_resource(
        &state,
        PrivateResourceKind::StatusPage,
        &status_page_id,
        &meta,
    )
    .await?;
    assert_oidc_provider_startable(scope, &provider)?;
    let cb = format!(
        "{}/status-page-oidc-callback/{status_page_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(&state, scope, &provider, &cb, &query, meta.cookie_protocol).await
}

/// `GET /status-page-oidc-callback/{statusPageId}/{statusPageOidcId}`
/// (`StatusPageOIDC.ts`).
pub(super) async fn handle_status_page_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((PathId(status_page_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::StatusPage, PrivateResourceKind::StatusPage);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/status-page-oidc-callback/{status_page_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (status_page_id.as_str(), provider_id.as_str());
    let signed_in =
        sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored, &meta).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

/// The OpenID Connect provider `provider_id` of the status page, dashboard or form `resource_id`,
/// which is on, or what its visitor reads.
async fn private_oidc_provider(
    state: &IdentityAppState,
    scope: OidcScope,
    resource_id: &str,
    provider_id: &str,
) -> Result<OidcProviderConfig, AuthError> {
    let refuse = |message: &str| AuthError::BadData(message.to_string());
    if !is_object_id(provider_id) {
        return Err(refuse(scope.no_provider_named_message()));
    }
    let provider = state.store.find_oidc_provider(provider_id).await?;
    provider
        .filter(|p| p.owner_id.as_deref() == Some(resource_id) && p.is_enabled)
        .ok_or_else(|| refuse(scope.provider_not_found_message()))
}

/// The rest of a status page's, dashboard's or form's OIDC callback, its
/// login session read: the provider of `resource_id` found, the code
/// exchanged, and the person signed in to the resource.
#[allow(clippy::too_many_arguments)]
pub(super) async fn sign_in_with_private_oidc(
    state: &IdentityAppState,
    scope: OidcScope,
    kind: PrivateResourceKind,
    (resource_id, provider_id): (&str, &str),
    redirect_uri: &str,
    query: &HashMap<String, String>,
    stored: &OidcStateCookiePayload,
    meta: &RequestMeta,
) -> Result<Response, AuthError> {
    let provider = private_oidc_provider(state, scope, resource_id, provider_id).await?;
    let outcome = exchange_oidc_code(state, scope, &provider, redirect_uri, query, stored).await?;
    if let Some(refusal) = OidcEmailVerificationGate::check(outcome.email_verification) {
        return Ok(message_page::response(refusal.title, refusal.message));
    }
    sign_in_resource(state, kind, resource_id, meta).await?;
    issue_private_sso_login_code_redirect(
        state,
        kind,
        resource_id,
        &outcome.email,
        PrivateSsoBinding {
            method: PrivateSsoMethod::Oidc,
            provider_id: provider.id.clone(),
        },
        &provider.name,
    )
    .await
}

pub(super) async fn handle_dashboard_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(dashboard_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    sign_in_resource(&state, PrivateResourceKind::Dashboard, &dashboard_id, &meta).await?;
    let scope = OidcScope::Dashboard;
    let provider = private_oidc_provider(&state, scope, &dashboard_id, &provider_id).await?;
    assert_oidc_provider_startable(scope, &provider)?;
    let cb = format!(
        "{}/dashboard-oidc-callback/{dashboard_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(&state, scope, &provider, &cb, &query, meta.cookie_protocol).await
}

/// `GET /dashboard-oidc-callback/{dashboardId}/{dashboardOidcId}`
/// (`DashboardOIDC.ts`).
pub(super) async fn handle_dashboard_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((PathId(dashboard_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::Dashboard, PrivateResourceKind::Dashboard);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/dashboard-oidc-callback/{dashboard_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (dashboard_id.as_str(), provider_id.as_str());
    let signed_in =
        sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored, &meta).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

pub(super) async fn handle_form_oidc_start(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Path((PathId(form_id), PathId(provider_id))): Path<(PathId, PathId)>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    sign_in_resource(&state, PrivateResourceKind::Form, &form_id, &meta).await?;
    let scope = OidcScope::Form;
    let provider = private_oidc_provider(&state, scope, &form_id, &provider_id).await?;
    assert_oidc_provider_startable(scope, &provider)?;
    let cb = format!(
        "{}/form-oidc-callback/{form_id}/{provider_id}",
        state.config.identity_address()
    );
    start_oidc_redirect(&state, scope, &provider, &cb, &query, meta.cookie_protocol).await
}

/// `GET /form-oidc-callback/{formId}/{formOidcId}` (`FormOIDC.ts`).
pub(super) async fn handle_form_oidc_callback(
    State(state): State<Arc<IdentityAppState>>,
    Path((PathId(form_id), PathId(provider_id))): Path<(PathId, PathId)>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let (scope, kind) = (OidcScope::Form, PrivateResourceKind::Form);
    let stored = read_oidc_login_session(&state, scope, &provider_id, &headers)?;
    let cb = format!(
        "{}/form-oidc-callback/{form_id}/{provider_id}",
        state.config.identity_address()
    );
    let ids = (form_id.as_str(), provider_id.as_str());
    let signed_in =
        sign_in_with_private_oidc(&state, scope, kind, ids, &cb, &query, &stored, &meta).await;
    Ok(forgetting(
        signed_in,
        &[login_session_removal(
            scope,
            &provider_id,
            meta.cookie_protocol,
        )],
    ))
}

// ============================================================================
// Shared Project / Global SSO Completion Helpers
// ============================================================================

pub(super) const PROJECT_SSO_IDENTITY_MISMATCH_TITLE: &str =
    "This account is linked to someone else.";
pub(super) const PROJECT_SSO_IDENTITY_MISMATCH_MESSAGE: &str = "Your identity provider signed you in as a different user from the one this OneUptime account is linked to through this project's single sign-on, so you were not signed in. If your account in the identity provider was created again, ask an admin of this project to remove you from the project and add you back.";
pub(super) const PROJECT_SSO_SIGN_IN_REFUSED_MESSAGE: &str =
    "Sign in to OneUptime another way, or ask your OneUptime administrator for help.";
pub(super) const SSO_NO_TEAMS_TITLE: &str = "No teams added.";
const SSO_NO_TEAMS_MESSAGE: &str = "No teams have been added to this SSO config. Please contact your admin and have default teams added.";
const OIDC_NO_TEAMS_MESSAGE: &str = "No teams have been added to this OIDC config. Please contact your admin and have default teams added.";
pub(super) const SSO_NO_TEAMS_ERROR: &str = "sso_no_default_teams";
pub(super) const SSO_NO_ROOM_TITLE: &str = "No room in this project.";
pub(super) const SSO_NO_ROOM_MESSAGE: &str = "This project's plan has no room for another person, so you were not added to it. Ask a Project Owner to free a seat or change its plan, then sign in again.";
pub(super) const SSO_NO_ROOM_ERROR: &str = "sso_project_full";
pub(super) const DEFAULT_INVITE_MESSAGE: &str = "You must be invited to a project on this OneUptime instance before you can sign in with SSO. Please contact your administrator.";
pub(super) const DEFAULT_NO_PROJECT_MESSAGE: &str = "You are not a member of any project on this OneUptime instance. Please contact your administrator to be invited.";
pub(super) const GLOBAL_SSO_NO_PROJECT_ACCESS_MESSAGE: &str = "This SSO provider does not grant access to any project you are a member of. Please contact your administrator.";
pub(super) const ACCOUNT_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

/// What somebody reads whom a project's provider would add to teams, when it has none: `kind` is
/// "saml" or "oidc".
fn no_teams_message(kind: &str) -> &'static str {
    match kind {
        "oidc" => OIDC_NO_TEAMS_MESSAGE,
        _ => SSO_NO_TEAMS_MESSAGE,
    }
}

pub(super) fn is_mobile_sso_callback(
    provider_id: &str,
    headers: &HeaderMap,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
) -> bool {
    let cookies = request_cookies(headers);
    let intent_val = cookies
        .get(&MobileSsoHandOff::intent_cookie_name(provider_id))
        .map(String::as_str);
    oidc_mobile_flow.is_some()
        || relay_state.is_some_and(|rs| rs == "mobile" || rs.starts_with("mobile:"))
        || intent_val.is_some()
}

pub(super) fn sso_message_response(
    title: &str,
    message: &str,
    mobile_error: &str,
    is_mobile: bool,
) -> Response {
    if is_mobile {
        let url = MobileSsoHandOff::build_error_url(mobile_error, Some(message));
        return found(&url).unwrap_or_else(IntoResponse::into_response);
    }
    message_page::response(title, message)
}

/// Global SSO refusal screen for `invitation_required` and `no_project_access`
/// (`SsoInviteScreen.ts`, #10865): shows the server's configured `HelpAndSupport`
/// invite message (with safe auto-linked web/email links on HTML, plain text on
/// mobile), falling back to `default_message` when unset or unchanged.
pub(super) async fn sso_invite_refusal_response(
    state: &IdentityAppState,
    title: &str,
    default_message: &str,
    mobile_error: &str,
    is_mobile: bool,
) -> Response {
    let custom = state.custom_sso_invite_message().await;
    if let Some(custom_message) = custom.filter(|m| m != default_message) {
        if is_mobile {
            let url = MobileSsoHandOff::build_error_url(mobile_error, Some(&custom_message));
            return found(&url).unwrap_or_else(IntoResponse::into_response);
        }
        let paragraphs = message_page::to_invite_message_paragraphs(&custom_message);
        if !paragraphs.is_empty() {
            return message_page::response_with_invite_paragraphs(title, &paragraphs);
        }
        return message_page::response(title, &custom_message);
    }
    sso_message_response(title, default_message, mobile_error, is_mobile)
}

/// Makes the account of `email`, which an identity provider vouches for, under the `name` it
/// gives, as much of it as an account holds. When another sign-in of the same person makes it
/// at the same moment, that account is theirs, and both sign in.
pub(super) async fn create_sso_or_provider_user(
    state: &IdentityAppState,
    email: &str,
    name: Option<&str>,
    attribution: Option<&SignUpAttribution>,
) -> Result<UserRecord, AuthError> {
    state
        .seat_limit_checker
        .assert_seat_available_for_new_user()
        .await?;
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(
        &generate_opaque_token(),
        &salt,
        &state.config.encryption_secret,
    )?;
    let record = UserRecord {
        id: Uuid::new_v4().to_string(),
        email: email.to_ascii_lowercase(),
        name: name
            .map(cut_to_account_name)
            .unwrap_or_default()
            .to_string(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
        is_password_generated: true,
        is_email_verified: true,
        is_blocked: false,
        is_master_admin: false,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    let store = &state.store;
    let saved = if attribution.is_some() {
        let created = store.create_user_with_attribution(record, attribution);
        created.await
    } else {
        store.upsert_user(record).await
    };
    let saved = match saved {
        Ok(saved) => saved,
        Err(error) => {
            // Only an account this sign-in would have made itself: any other one is asked, at
            // the next sign-in, what every account is asked.
            let made_meanwhile = store.find_user_by_email(email).await?.filter(|user| {
                user.is_email_verified
                    && !user.is_blocked
                    && !user.is_master_admin
                    && !user.enable_two_factor_auth
            });
            return made_meanwhile.ok_or(error);
        }
    };
    state.notify_user_created(CreatedUserEvent {
        user_id: saved.id.clone(),
        email: saved.email.clone(),
        name: saved.name.clone(),
        company_phone_number: None,
        company_name: None,
        attribution: attribution.cloned(),
    });
    Ok(saved)
}

/// What a browser's sign-in through a project's or the server's provider keeps with the session
/// it gives (Node's `identityProviderSignOut`): a SAML sign-in, which the provider's own
/// sign-out ends, or what an OpenID Connect provider gave to sign the person out of it too.
#[derive(Debug)]
pub(super) enum ProviderSignIn {
    Saml(SamlSessionSignIn),
    Oidc(OidcSessionSignIn),
}

/// Keeps `sign_in` with session `session_id`, when there is one.
pub(super) async fn record_provider_sign_in(
    state: &IdentityAppState,
    session_id: &str,
    sign_in: Option<ProviderSignIn>,
) -> Result<(), AuthError> {
    match sign_in {
        Some(ProviderSignIn::Saml(sign_in)) => {
            state
                .store
                .record_session_saml_sign_in(session_id, sign_in)
                .await
        }
        Some(ProviderSignIn::Oidc(sign_in)) => {
            state
                .store
                .record_session_oidc_sign_in(session_id, sign_in)
                .await
        }
        None => Ok(()),
    }
}

/// What a browser's sign-in through `provider` keeps to sign the person out of it too, while
/// the provider asks for it (`IdentityProviderSignOut.forSignIn`): its discovery's
/// `end_session_endpoint` and the sign-in's ID token. The mobile app's sign-ins keep nothing:
/// the app signs out of OneUptime alone.
pub(super) fn oidc_sign_in_for_sign_out(
    provider: &OidcProviderConfig,
    provider_type: &str,
    provider_id: &str,
    outcome: &crate::oidc::OidcCallbackOutcome,
    is_mobile: bool,
) -> Option<ProviderSignIn> {
    if is_mobile {
        return None;
    }
    OidcSessionSignIn::for_sign_in(
        provider.sign_out_of_identity_provider,
        provider_type,
        provider_id,
        outcome.end_session_endpoint.as_deref(),
        &outcome.id_token,
    )
    .map(ProviderSignIn::Oidc)
}

pub(super) struct ProjectSsoCompletion<'a> {
    pub(super) project_id: &'a str,
    /// The provider whose settings the sign-in was checked with.
    pub(super) provider: &'a ProviderToConfirm,
    pub(super) provider_type: &'a str,
    pub(super) default_team_ids: &'a [String],
    pub(super) email: &'a str,
    pub(super) name: Option<&'a str>,
    pub(super) object_id: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) meta: &'a RequestMeta,
    pub(super) relay_state: Option<&'a str>,
    pub(super) oidc_mobile_flow: Option<Option<&'a str>>,
    pub(super) provider_sign_in: Option<ProviderSignIn>,
    pub(super) sign_in_again: Option<SessionSignInAgain>,
}

/// Refuses a sign-in whose provider signs nobody in any more. How long a sign-in takes is the
/// provider's choice, and meanwhile its project may have been blocked, or the provider switched
/// off or removed.
async fn assert_still_signs_people_in(
    state: &IdentityAppState,
    kind: &str,
    project_id: &str,
    provider_id: &str,
) -> Result<(), AuthError> {
    let store = &state.store;
    let (provider, refusal) = if kind == "saml" {
        let found = store.find_saml_provider(provider_id).await?;
        (
            found.map(|p| (p.owner_id, p.is_enabled)),
            "SSO Config not found",
        )
    } else {
        let found = store.find_oidc_provider(provider_id).await?;
        (
            found.map(|p| (p.owner_id, p.is_enabled)),
            OidcScope::Project.provider_not_found_message(),
        )
    };
    match provider {
        Some((Some(owner), true)) if owner == project_id => Ok(()),
        _ => Err(AuthError::BadData(refusal.to_string())),
    }
}

/// What a sign-in is answered whose consent ended while it was under way.
const CONSENT_ENDED_MESSAGE: &str = "Single sign-on has to be confirmed again for this account. Sign in with it again and we will email you a new link.";

/// What somebody's consent lets a project's provider do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Consented {
    /// Nothing: there is none for what the provider is now.
    Nothing,
    /// It would sign them in, had it been given past the second step that their account has.
    LacksSecondStep,
    SignsIn,
}

/// What `user` lets `provider` of a project do.
async fn consented(
    state: &IdentityAppState,
    project_id: &str,
    user: Option<&UserRecord>,
    provider: &ConsentProvider,
) -> Result<Consented, AuthError> {
    // Asked of every address: its account's consent, or a stand-in's when it
    // has none, so no sign-in answers sooner for the account behind it
    // (`ProjectSsoSignInGate.decideOnHostedService`).
    let consent_of = user.map_or(NO_ACCOUNT_CONSENT_STAND_IN, |u| u.id.as_str());
    let consent = state
        .store
        .find_project_sso_consent(project_id, consent_of, provider)
        .await?;
    let (Some(consent), Some(user)) = (consent, user) else {
        return Ok(Consented::Nothing);
    };
    // One from the mailbox alone does for an account that has nothing else: nobody else would
    // ask for its second step.
    let does = consent.is_second_step_passed || !has_second_step(state, user).await?;
    Ok(match does {
        true => Consented::SignsIn,
        false => Consented::LacksSecondStep,
    })
}

/// What a sign-in was started with that the page in its way hands on to the next one: what the
/// mobile app asked with, or that the person is to sign in afresh. `Err` answers an app that could
/// not go on after the page, before anybody enters a code for nothing.
async fn started_with(
    state: &IdentityAppState,
    provider_id: &str,
    (headers, meta): (&HeaderMap, &RequestMeta),
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
    is_again: bool,
) -> Result<Vec<(&'static str, String)>, Response> {
    if !is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow) {
        let again = is_again.then(|| (REAUTHENTICATE_QUERY_PARAM, "true".to_string()));
        return Ok(again.into_iter().collect());
    }
    let to_app = |error, said: &str| sso_message_response("", said, error, true);
    let (expired, expired_said) = (
        MOBILE_SSO_HAND_OFF_EXPIRED_ERROR,
        MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE,
    );
    let protocol = meta.cookie_protocol;
    let flow = mobile_flow_id(
        provider_id,
        headers,
        protocol,
        relay_state,
        oidc_mobile_flow,
    );
    let Some(flow) = flow.filter(|id| !id.is_empty()) else {
        return Err(to_app(expired, crate::oidc::MOBILE_SSO_APP_TOO_OLD_MESSAGE));
    };
    match MobileSsoHandOff::take_flow(state.challenges.as_ref(), &flow).await {
        Ok(Some(asked)) => Ok(vec![
            ("mobile", "true".to_string()),
            ("state", asked.state),
            ("codeChallenge", asked.code_challenge),
            ("codeChallengeMethod", asked.code_challenge_method),
        ]),
        Ok(None) => Err(to_app(expired, expired_said)),
        Err(error) => Err(to_app(MOBILE_SSO_HAND_OFF_FAILED_ERROR, &error.to_string())),
    }
}

pub(super) async fn complete_project_sso_login(
    state: &IdentityAppState,
    completion: ProjectSsoCompletion<'_>,
) -> Result<Response, AuthError> {
    let ProjectSsoCompletion {
        project_id,
        provider,
        provider_type,
        default_team_ids,
        email,
        name,
        object_id,
        headers,
        meta,
        relay_state,
        oidc_mobile_flow,
        provider_sign_in,
        sign_in_again,
    } = completion;
    let (kind, provider_id) = (provider.consent.kind, provider.consent.id.as_str());
    let provider_name = provider.name.as_str();
    let is_mobile = is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow);
    // A sign-in the provider vouched for that OneUptime refuses, for the audit log of every
    // project the account's person is a member of (issue #6788), after the answer. The provider
    // is this project's: only this project's entry names it.
    let refused = |user_id: &str, reason: SignInFailureReason| {
        let method = if kind == "saml" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        };
        let project = Uuid::parse_str(project_id).ok();
        let sign_in = AttemptedSignIn::through(method, Some(provider_name), project);
        state.record_failed_sign_in(user_id, reason, sign_in, &meta.origin);
    };
    let of_another_person = || {
        sso_message_response(
            PROJECT_SSO_IDENTITY_MISMATCH_TITLE,
            PROJECT_SSO_IDENTITY_MISMATCH_MESSAGE,
            PROJECT_SSO_IDENTITY_MISMATCH_ERROR,
            is_mobile,
        )
    };
    let existing = state.store.find_user_by_email(email).await?;
    if let Some(ref u) = existing {
        let bound = state
            .store
            .get_project_sso_binding(provider_id, &u.id)
            .await?;
        if ProjectSsoIdentityBinding::is_bound_to_another_person(bound.as_deref(), object_id) {
            refused(&u.id, SignInFailureReason::SingleSignOnRefused);
            return Ok(of_another_person());
        }
    }

    let valid_teams = state.store.valid_project_teams(project_id).await?;
    let joinable_teams = filter_project_teams(default_team_ids, &valid_teams);
    let consent = consented(state, project_id, existing.as_ref(), &provider.consent).await?;

    let decision = ProjectSsoSignInGate::evaluate(
        state.config.is_billing_enabled,
        existing.as_ref().map(|u| ProjectSsoGateUser {
            is_blocked: u.is_blocked,
            is_master_admin: u.is_master_admin,
            is_email_verified: u.is_email_verified,
            has_project_consent: consent != Consented::Nothing,
        }),
        !joinable_teams.is_empty(),
    );

    // What a refused account's own audit logs record (`ProjectSsoSignInGate.getFailureReason`).
    if decision.outcome != ProjectSsoGateOutcome::SignIn {
        let reason = match decision.reason {
            Some(ProjectSsoGateReason::Blocked) => Some(SignInFailureReason::AccountBlocked),
            Some(ProjectSsoGateReason::Administrator) => {
                Some(SignInFailureReason::SingleSignOnRefused)
            }
            _ => None,
        };
        if let (Some(reason), Some(user)) = (reason, existing.as_ref()) {
            refused(&user.id, reason);
        }
    }

    match decision.outcome {
        ProjectSsoGateOutcome::CheckEmail => {
            // The link goes to the mailbox, once the answer has gone
            // (`ProjectSsoSignInGate.decideOnHostedService`): the answer is the
            // same for every address, and never carries the link.
            if decision.should_send_confirmation_email {
                let state = state.clone();
                let (email, name) = (email.to_string(), name.map(str::to_string));
                let (project, provider) = (project_id.to_string(), provider.clone());
                let origin = meta.origin.clone();
                let after_answer = state.after_answer.clone();
                after_answer.run(async move {
                    match existing {
                        Some(user) => {
                            request_confirmation(&state, &user, &project, &provider, &origin).await
                        }
                        None => {
                            let name = name.as_deref();
                            let ask = request_confirmation_for_new_account;
                            ask(&state, &email, name, &project, &provider, &origin).await
                        }
                    }
                });
            }
            return Ok(sso_message_response(
                PROJECT_SSO_CONFIRMATION_REQUIRED_TITLE,
                PROJECT_SSO_CONFIRMATION_REQUIRED_MESSAGE,
                PROJECT_SSO_CONFIRMATION_REQUIRED_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::Refused => {
            return Ok(sso_message_response(
                PROJECT_SSO_SIGN_IN_REFUSED_TITLE,
                PROJECT_SSO_SIGN_IN_REFUSED_MESSAGE,
                PROJECT_SSO_SIGN_IN_REFUSED_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::NoTeams => {
            return Ok(sso_message_response(
                SSO_NO_TEAMS_TITLE,
                no_teams_message(kind),
                SSO_NO_TEAMS_ERROR,
                is_mobile,
            ));
        }
        ProjectSsoGateOutcome::SignIn => {}
    }

    // Who lacks nothing but their second step is asked for it at once: their mailbox could say
    // no more than that they agreed to this provider, which they have.
    if let (true, Consented::LacksSecondStep, Some(user)) =
        (state.config.is_billing_enabled, consent, existing.as_ref())
    {
        let (request, is_again) = ((headers, meta), sign_in_again.is_some());
        let started = started_with(
            state,
            provider_id,
            request,
            relay_state,
            oidc_mobile_flow,
            is_again,
        );
        let started = match started.await {
            Ok(started) => started,
            Err(answer) => return Ok(answer),
        };
        let page = second_step_page(state, user, project_id, &provider.consent).await?;
        let mut page = url::form_urlencoded::Serializer::new(page);
        return found(&page.extend_pairs(started).finish());
    }

    // Past the gate, an account that exists signs in as itself and an
    // address with none gets one (should_provision_new_user).
    let mut user = match existing {
        Some(user) => user,
        None => create_sso_or_provider_user(state, email, name, None).await?,
    };

    if let Some(oid) = object_id {
        // Bound by now to this object id, unless another sign-in bound it
        // to another one in the meantime.
        let store = &state.store;
        let binding = store.bind_project_sso_identity(provider_id, &user.id, oid);
        let bound = binding.await?;
        if !bound {
            refused(&user.id, SignInFailureReason::SingleSignOnRefused);
            return Ok(of_another_person());
        }
    }

    let has_membership = state
        .store
        .has_any_project_membership(project_id, &user.id)
        .await?;
    if has_membership {
        let _ = state
            .store
            .accept_pending_project_invitations(project_id, &user.id)
            .await?;
    } else {
        let store = &state.store;
        let added = store
            .add_user_to_project_teams(project_id, &user.id, &joinable_teams)
            .await?;
        match added {
            SsoTeamMembershipOutcome::Added => {}
            SsoTeamMembershipOutcome::NoRoom => {
                return Ok(sso_message_response(
                    SSO_NO_ROOM_TITLE,
                    SSO_NO_ROOM_MESSAGE,
                    SSO_NO_ROOM_ERROR,
                    is_mobile,
                ));
            }
            SsoTeamMembershipOutcome::NoTeams => {
                return Ok(sso_message_response(
                    SSO_NO_TEAMS_TITLE,
                    no_teams_message(kind),
                    SSO_NO_TEAMS_ERROR,
                    is_mobile,
                ));
            }
        }
    }

    user = state.store.find_user_by_id(&user.id).await?.unwrap_or(user);
    refresh_all_permissions(state, &user).await?;
    assert_still_signs_people_in(state, kind, project_id, provider_id).await?;
    if state.config.is_billing_enabled {
        // A password reset, or the second step turned on, may have ended it meanwhile.
        let consent = consented(state, project_id, Some(&user), &provider.consent).await?;
        if consent != Consented::SignsIn {
            return Err(AuthError::BadData(CONSENT_ENDED_MESSAGE.to_string()));
        }
    }
    let sign_in = SessionSignIn {
        method: if kind == "saml" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        },
        second_factor: None,
        sso_provider_name: (!provider_name.is_empty()).then(|| provider_name.to_string()),
        sso_provider_id: Some(provider_id.to_string()),
        sso_project_id: Some(project_id.to_string()),
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    let asked = app_request_of_callback(
        state,
        provider_id,
        headers,
        meta.cookie_protocol,
        relay_state,
        oidc_mobile_flow,
    );
    let app = match asked.await {
        Ok(app) => app,
        Err(link) => return found(&link),
    };
    let gone = confirm_address_for_project(state, &mut user).await?;
    let (session, access_token, mut cookies, lengths) =
        issue_user_session_with_lengths(state, &user, false, headers, meta, device, Some(sign_in))
            .await?;
    // As long as the server's lengths let an SSO sign-in last.
    let sso_lifetime = sso_sign_in_lifetime_in_seconds(lengths.as_ref());
    let sso_token = JsonWebToken::sign_sso_token(
        &state.config.token_signing_key,
        &SsoSignInClaims {
            user_id: user.id.clone(),
            project_id: Some(project_id.to_string()),
            name: user.name.clone(),
            email: user.email.clone(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider_id.to_string()),
            sso_provider_type: Some(provider_type.to_string()),
        },
        Some(sso_lifetime),
        None,
    )?;

    if let Some(asked) = app {
        let sign_in = MobileSsoSignIn {
            access_token,
            refresh_token: session.refresh_token,
            refresh_token_expires_at: session
                .refresh_token_expires_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            is_master_admin: user.is_master_admin,
            global_sso_token: None,
            sso_token: Some(sso_token),
            project_id: Some(project_id.to_string()),
        };
        return respond_to_mobile_sso_success(state, &asked, gone, &user, &sign_in).await;
    }

    // A browser's sign-in, which the provider's own sign-out may end, or which signing out of
    // OneUptime signs out of the provider too.
    record_provider_sign_in(state, &session.id, provider_sign_in).await?;
    cookies.push(build_project_sso_cookie(
        project_id,
        &sso_token,
        sso_lifetime,
        meta.cookie_protocol,
    ));
    // The project's dashboard, at the server's address.
    let dashboard = format!("{}/dashboard/{project_id}", state.config.server_address());
    arrive(state, gone, &user, &dashboard, &cookies).await
}

pub(super) struct GlobalSsoCompletion<'a> {
    pub(super) provider_id: &'a str,
    pub(super) provider_name: &'a str,
    pub(super) provider_type: &'a str,
    pub(super) disable_sign_up_with_sso: bool,
    pub(super) attachments: &'a [crate::saml::GlobalSsoAttachment],
    pub(super) email: &'a str,
    pub(super) name: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) meta: &'a RequestMeta,
    pub(super) relay_state: Option<&'a str>,
    pub(super) oidc_mobile_flow: Option<Option<&'a str>>,
    pub(super) provider_sign_in: Option<ProviderSignIn>,
    pub(super) sign_in_again: Option<SessionSignInAgain>,
}

pub(super) async fn complete_global_sso_login(
    state: &IdentityAppState,
    completion: GlobalSsoCompletion<'_>,
) -> Result<Response, AuthError> {
    let GlobalSsoCompletion {
        provider_id,
        provider_name,
        provider_type,
        disable_sign_up_with_sso,
        attachments,
        email,
        name,
        headers,
        meta,
        relay_state,
        oidc_mobile_flow,
        provider_sign_in,
        sign_in_again,
    } = completion;
    let is_mobile = is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow);
    if !attachments.is_empty() {
        let store = state.store.as_ref();
        global_sso_log::teams_of_other_projects(store, provider_type, provider_id).await;
    }
    // A sign-in the provider vouched for that OneUptime refuses, for the audit log of every
    // project the account's person is a member of (issue #6788), after the answer. The server's
    // own provider: every project's entry names it.
    let refused = |user_id: &str, reason: SignInFailureReason| {
        let method = if provider_type == "GlobalSSO" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        };
        let sign_in = AttemptedSignIn::through(method, Some(provider_name), None);
        state.record_failed_sign_in(user_id, reason, sign_in, &meta.origin);
    };
    let mut user = match state.store.find_user_by_email(email).await? {
        Some(u) => {
            if u.is_blocked {
                refused(&u.id, SignInFailureReason::AccountBlocked);
                return Ok(sso_message_response(
                    "Account blocked.",
                    ACCOUNT_BLOCKED_MESSAGE,
                    "account_blocked",
                    is_mobile,
                ));
            }
            u
        }
        None => {
            if let Some(refusal) =
                GlobalSsoProvisioning::newcomer_refusal(disable_sign_up_with_sso, attachments)
            {
                global_sso_log::turned_away(provider_type, provider_name, provider_id, refusal);
                return Ok(sso_invite_refusal_response(
                    state,
                    "You need to be invited.",
                    DEFAULT_INVITE_MESSAGE,
                    "invitation_required",
                    is_mobile,
                )
                .await);
            }
            create_sso_or_provider_user(state, email, name, None).await?
        }
    };

    for att in attachments
        .iter()
        .filter(|a| a.is_enabled && !a.valid_team_ids.is_empty())
    {
        // Somebody already in the project, or invited to it, keeps the teams they have there
        // (`GlobalSsoProvisioning.addToAttachedProjects`): a sign-in never gives back a team
        // somebody was taken out of, nor accepts an invitation for them.
        if state
            .store
            .has_any_project_membership(&att.project_id, &user.id)
            .await?
        {
            continue;
        }
        let joined = state
            .store
            .add_user_to_project_teams(&att.project_id, &user.id, &att.valid_team_ids)
            .await?;
        if joined == SsoTeamMembershipOutcome::NoRoom {
            global_sso_log::no_room(provider_type, &user.id, &att.project_id);
        }
    }
    refresh_all_permissions(state, &user).await?;

    let projects = state.store.user_projects(&user.id).await?;
    let restricted_providers = state
        .store
        .list_global_providers_kept_to_attached_projects()
        .await?;
    let is_restricted_provider = restricted_providers.iter().any(|id| id == provider_id);
    if is_restricted_provider
        && GlobalSsoProvisioning::is_restricted_from_every_project(attachments, &projects)
    {
        return Ok(sso_message_response(
            "No project access.",
            GLOBAL_SSO_NO_PROJECT_ACCESS_MESSAGE,
            "no_project_access",
            is_mobile,
        ));
    }
    // A member of no project, an invitation not accepted yet counting as one (Node counted every
    // membership of the person), needs an invitation first.
    if projects.is_empty() && !state.store.has_any_membership(&user.id).await? {
        return Ok(sso_invite_refusal_response(
            state,
            "No project access.",
            DEFAULT_NO_PROJECT_MESSAGE,
            "no_project_access",
            is_mobile,
        )
        .await);
    }

    let sign_in = SessionSignIn {
        method: if provider_type == "GlobalSSO" {
            SignInMethod::Saml
        } else {
            SignInMethod::OpenIdConnect
        },
        second_factor: None,
        sso_provider_name: (!provider_name.is_empty()).then(|| provider_name.to_string()),
        sso_provider_id: Some(provider_id.to_string()),
        sso_project_id: None,
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    let asked = app_request_of_callback(
        state,
        provider_id,
        headers,
        meta.cookie_protocol,
        relay_state,
        oidc_mobile_flow,
    );
    let app = match asked.await {
        Ok(app) => app,
        Err(link) => return found(&link),
    };
    // The server's own provider vouches for the address, as it does for a new account's.
    let gone = confirm_proved_address(state, &mut user).await?;
    // A sign-in through the server's provider is an SSO sign-in (Node's `isGlobalLogin: false`):
    // the SSO session lengths apply to it, and ending the sessions without SSO leaves it.
    let (session, access_token, mut cookies, lengths) =
        issue_user_session_with_lengths(state, &user, false, headers, meta, device, Some(sign_in))
            .await?;
    // As long as the server's lengths let an SSO sign-in last.
    let sso_lifetime = sso_sign_in_lifetime_in_seconds(lengths.as_ref());
    let global_sso_token = JsonWebToken::sign_sso_token(
        &state.config.token_signing_key,
        &SsoSignInClaims {
            user_id: user.id.clone(),
            project_id: None,
            name: user.name.clone(),
            email: user.email.clone(),
            is_master_admin: false,
            is_general_login: false,
            sso_provider_id: Some(provider_id.to_string()),
            sso_provider_type: Some(provider_type.to_string()),
        },
        Some(sso_lifetime),
        None,
    )?;

    if let Some(asked) = app {
        let sign_in = MobileSsoSignIn {
            access_token,
            refresh_token: session.refresh_token,
            refresh_token_expires_at: session
                .refresh_token_expires_at
                .to_rfc3339_opts(SecondsFormat::Millis, true),
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            is_master_admin: user.is_master_admin,
            global_sso_token: Some(global_sso_token),
            sso_token: None,
            project_id: None,
        };
        return respond_to_mobile_sso_success(state, &asked, gone, &user, &sign_in).await;
    }

    // A browser's sign-in, which the provider's own sign-out may end, or which signing out of
    // OneUptime signs out of the provider too.
    record_provider_sign_in(state, &session.id, provider_sign_in).await?;
    cookies.push(build_global_sso_cookie(
        &global_sso_token,
        sso_lifetime,
        meta.cookie_protocol,
    ));
    // A global sign-in spans projects: the dashboard, at the server's address.
    let dashboard = format!("{}/dashboard", state.config.server_address());
    arrive(state, gone, &user, &dashboard, &cookies).await
}

/// What the mobile app asked with when it started the sign-in that a provider's callback answers,
/// if that is one of the app's ([`take_app_request`]).
async fn app_request_of_callback(
    state: &IdentityAppState,
    provider_id: &str,
    headers: &HeaderMap,
    cookie_protocol: HttpProtocol,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
) -> Result<Option<MobileSsoHandOffRequest>, String> {
    if !is_mobile_sso_callback(provider_id, headers, relay_state, oidc_mobile_flow) {
        return Ok(None);
    }
    let flow_id = mobile_flow_id(
        provider_id,
        headers,
        cookie_protocol,
        relay_state,
        oidc_mobile_flow,
    );
    let asked = take_app_request(state, flow_id.as_deref()).await?;
    Ok(Some(asked))
}

/// The app's sign-in that a callback answers, as far as its browser can say
/// ([`MobileSsoHandOff::resolve_flow_id`]).
fn mobile_flow_id(
    provider_id: &str,
    headers: &HeaderMap,
    cookie_protocol: HttpProtocol,
    relay_state: Option<&str>,
    oidc_mobile_flow: Option<Option<&str>>,
) -> Option<String> {
    let cookies = request_cookies(headers);
    let intent = cookies.get(&MobileSsoHandOff::intent_cookie_name(provider_id));
    MobileSsoHandOff::resolve_flow_id(
        oidc_mobile_flow.flatten(),
        relay_state,
        intent.map(String::as_str),
        cookie_protocol,
    )
}
