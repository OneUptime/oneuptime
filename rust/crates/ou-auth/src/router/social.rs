//! Google, Microsoft, and Marketplace (Vercel) sign-in handlers.

use super::*;

// ============================================================================
// 3. Google & Microsoft Sign-In (`/google/*`, `/microsoft/*`)
// ============================================================================

pub(super) async fn handle_google_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let Some(cfg) = state.config.google_sign_in.as_ref() else {
        return Ok(provider_not_offered(&GOOGLE, is_mobile));
    };
    if let Some(refusal) = provider_sso_refusal(&state, &GOOGLE, is_mobile).await {
        return Ok(refusal);
    }
    let mobile_flow_id = match start_provider_mobile_flow(&state, &query, is_mobile).await {
        Ok(flow_id) => flow_id,
        Err(redirect) => return Ok(redirect),
    };
    let params = OidcAuthParameters::generate();
    let is_again = is_sign_in_again_requested(&query) && !is_mobile;
    let auth_url = GoogleSignIn::build_authorization_url(cfg, &params, is_again)?;
    let state_cookie = build_provider_state_cookie(
        &state,
        &GOOGLE,
        &params,
        meta.cookie_protocol,
        is_mobile,
        mobile_flow_id,
        is_again.then(|| Utc::now().timestamp_millis()),
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

pub(super) async fn handle_google_callback(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let client = state
        .config
        .google_sign_in
        .as_ref()
        .map(|cfg| ProviderClient {
            client_id: &cfg.client_id,
            client_secret: &cfg.client_secret,
            redirect_uri: &cfg.redirect_uri,
        });
    provider_callback(&state, &headers, &meta, &query, &GOOGLE, client).await
}

pub(super) async fn handle_microsoft_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, AuthError> {
    let is_mobile = query.get("mobile").map(String::as_str) == Some("true");
    let Some(cfg) = state.config.microsoft_sign_in.as_ref() else {
        return Ok(provider_not_offered(&MICROSOFT, is_mobile));
    };
    if let Some(refusal) = provider_sso_refusal(&state, &MICROSOFT, is_mobile).await {
        return Ok(refusal);
    }
    let mobile_flow_id = match start_provider_mobile_flow(&state, &query, is_mobile).await {
        Ok(flow_id) => flow_id,
        Err(redirect) => return Ok(redirect),
    };
    let params = OidcAuthParameters::generate();
    let is_again = is_sign_in_again_requested(&query) && !is_mobile;
    let auth_url = MicrosoftSignIn::build_authorization_url(cfg, &params, is_again)?;
    let state_cookie = build_provider_state_cookie(
        &state,
        &MICROSOFT,
        &params,
        meta.cookie_protocol,
        is_mobile,
        mobile_flow_id,
        is_again.then(|| Utc::now().timestamp_millis()),
    )?;
    redirect_with_cookies(&auth_url, &[state_cookie])
}

/// Starts a mobile PKCE hand-off flow for Google or Microsoft sign-in when
/// `is_mobile` is true (`ProviderSignIn.ts` lines 420-439). Returns
/// `Err(deep_link_redirect)` if the PKCE parameters are invalid or the
/// challenge store cannot accept the flow.
pub(super) async fn start_provider_mobile_flow(
    state: &IdentityAppState,
    query: &HashMap<String, String>,
    is_mobile: bool,
) -> Result<Option<String>, Response> {
    if !is_mobile {
        return Ok(None);
    }
    let started = async {
        let Some(hand_off) = MobileSsoHandOff::read_request(query)? else {
            return Ok(None);
        };
        let flow_id = MobileSsoHandOff::start_flow(state.challenges.as_ref(), &hand_off).await?;
        Ok::<Option<String>, AuthError>(Some(flow_id))
    }
    .await;
    match started {
        Ok(flow_id) => Ok(flow_id),
        Err(error) => {
            let desc = error.to_string();
            let desc = if desc.is_empty() {
                MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE
            } else {
                desc.as_str()
            };
            let url =
                MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_FAILED_ERROR, Some(desc));
            Err(found(&url).unwrap_or_else(IntoResponse::into_response))
        }
    }
}

pub(super) async fn handle_microsoft_callback(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Query(query): Query<HashMap<String, String>>,
) -> Response {
    let client = state
        .config
        .microsoft_sign_in
        .as_ref()
        .map(|cfg| ProviderClient {
            client_id: &cfg.client_id,
            client_secret: &cfg.client_secret,
            redirect_uri: &cfg.redirect_uri,
        });
    provider_callback(&state, &headers, &meta, &query, &MICROSOFT, client).await
}

/// How this server signs in with a provider: its client, as configured.
pub(super) struct ProviderClient<'a> {
    client_id: &'a str,
    client_secret: &'a str,
    redirect_uri: &'a str,
}

/// Renders an error/status message as Node's `ProviderSignIn.ts` `renderMessage`:
/// redirects back to `oneuptime://sso-callback?error=...&errorDescription=...`
/// for mobile sign-ins, or renders the HTML message page for browser sign-ins.
pub(super) fn provider_message(title: &str, message: &str, is_mobile: bool) -> Response {
    if is_mobile {
        let url = MobileSsoHandOff::build_error_url(title, Some(message));
        return found(&url).unwrap_or_else(IntoResponse::into_response);
    }
    message_page::response(title, message)
}

/// Node's `renderNotOffered`: the page (or mobile deep link) for a provider
/// this server has no app for.
pub(super) fn provider_not_offered(provider: &SocialProvider, is_mobile: bool) -> Response {
    let name = provider.name;
    provider_message(
        &format!("Sign in with {name} is not available."),
        &format!("This OneUptime server does not offer Sign in with {name}. Please sign in with your email and password."),
        is_mobile,
    )
}

/// Node's `refuseWhileSsoIsRequired`: a provider's sign-in is not single
/// sign-on, so while the server requires SSO it signs nobody in, nor when
/// that cannot be read. The page (or mobile deep link) to answer, or none to go on.
pub(super) async fn provider_sso_refusal(
    state: &IdentityAppState,
    provider: &SocialProvider,
    is_mobile: bool,
) -> Option<Response> {
    let name = provider.name;
    match state.store.get_global_settings().await {
        Ok(settings) if !settings.is_sso_required => None,
        Ok(_) => Some(provider_message(
            "Sign in with SSO instead.",
            SSO_REQUIRED_SIGN_IN_MESSAGE,
            is_mobile,
        )),
        Err(error) => {
            tracing::error!(%error, provider = name, "Whether SSO is required could not be read.");
            Some(provider_message(
                &format!("We could not sign you in with {name}."),
                "Something went wrong. Please try again in a moment.",
                is_mobile,
            ))
        }
    }
}

/// Decodes the signed provider state cookie without checking `query["state"]`
/// yet, so `isMobile` and `mobileFlowId` are recovered before any refusal runs
/// (`ProviderSignIn.ts` lines 480-496).
pub(super) fn decode_provider_state_cookie(
    state: &IdentityAppState,
    headers: &HeaderMap,
    provider: &SocialProvider,
) -> Option<OidcStateCookiePayload> {
    let cookies = request_cookies(headers);
    let raw = cookies.get(&provider.state_cookie_name())?;
    verify_oidc_state_cookie(&state.config.token_signing_key, raw, None).ok()
}

/// Where Google or Microsoft sends a sign-in back (`ProviderSignIn`'s
/// callback). Whatever stops it is shown on Node's message page (or routed
/// back to the mobile app via `oneuptime://sso-callback` when `isMobile`).
/// Once the server offers the provider, every answer takes the sign-in's state
/// cookie and the sign-up's attribution cookie away.
pub(super) async fn provider_callback(
    state: &IdentityAppState,
    headers: &HeaderMap,
    meta: &RequestMeta,
    query: &HashMap<String, String>,
    provider: &SocialProvider,
    client: Option<ProviderClient<'_>>,
) -> Response {
    let decoded_state = decode_provider_state_cookie(state, headers, provider);
    let is_mobile = decoded_state.as_ref().is_some_and(|s| s.is_mobile);
    let Some(client) = client else {
        return provider_not_offered(provider, is_mobile);
    };
    let cookies = request_cookies(headers);
    let attribution = SignUpAttribution::from_sign_in_cookie(
        cookies
            .get(SIGN_IN_ATTRIBUTION_COOKIE_NAME)
            .map(String::as_str),
    );
    let answer = provider_callback_answer(
        state,
        SocialCallbackContext {
            headers,
            meta,
            query,
            provider,
            client: &client,
            decoded_state,
            attribution,
        },
    );
    let protocol = meta.cookie_protocol;
    let spent = [
        BuiltCookie::removal(
            provider.state_cookie_name(),
            provider.state_cookie_path(),
            protocol,
            false,
        ),
        BuiltCookie::removal(
            SIGN_IN_ATTRIBUTION_COOKIE_NAME,
            SIGN_IN_ATTRIBUTION_COOKIE_PATH,
            protocol,
            false,
        ),
    ];
    attach_cookies(answer.await, &spent)
}

pub(super) struct SocialCallbackContext<'a> {
    pub(super) headers: &'a HeaderMap,
    pub(super) meta: &'a RequestMeta,
    pub(super) query: &'a HashMap<String, String>,
    pub(super) provider: &'a SocialProvider,
    pub(super) client: &'a ProviderClient<'a>,
    pub(super) decoded_state: Option<OidcStateCookiePayload>,
    pub(super) attribution: Option<SignUpAttribution>,
}

/// The callback's answer for a provider this server offers, in Node's
/// order: SSO, a sign-in the visitor cancelled, one whose state is not
/// this browser's, the provider's answer, then the account. What went
/// wrong with the provider is logged; the visitor is told the provider's
/// own words for what they can act on, and "please try again" otherwise.
pub(super) async fn provider_callback_answer(
    state: &IdentityAppState,
    ctx: SocialCallbackContext<'_>,
) -> Response {
    let SocialCallbackContext {
        headers,
        meta,
        query,
        provider,
        client,
        decoded_state,
        attribution,
    } = ctx;
    let name = provider.name;
    let is_mobile = decoded_state.as_ref().is_some_and(|s| s.is_mobile);
    let mobile_flow_id = decoded_state
        .as_ref()
        .and_then(|s| s.mobile_flow_id.clone())
        .filter(|id| !id.is_empty());

    // Turned on while this sign-in was at the provider: it finishes nowhere.
    if let Some(refusal) = provider_sso_refusal(state, provider, is_mobile).await {
        return refusal;
    }
    if query.contains_key("error") {
        return provider_message(
            "Sign in was cancelled.",
            &format!("{name} did not sign you in. Please try again, or sign in with your email and password."),
            is_mobile,
        );
    }
    let stored = decoded_state.filter(|s| {
        query
            .get("state")
            .is_some_and(|sent| bool::from(s.state.as_bytes().ct_eq(sent.as_bytes())))
    });
    let Some((stored, code)) = stored.zip(query.get("code")) else {
        return provider_message(
            "Your sign-in expired.",
            &format!("Please start signing in with {name} again."),
            is_mobile,
        );
    };
    let identity = async {
        let claims =
            exchange_provider_code_for_claims(state, provider, client, code, &stored).await?;
        let auth_time = read_auth_time(&claims);
        let (email, person) = (provider.read_identity)(&claims, &stored.nonce)?;
        Ok::<(String, Option<String>, Option<DateTime<Utc>>), AuthError>((email, person, auth_time))
    }
    .await;
    let (email, person, auth_time) = match identity {
        Ok(identity) => identity,
        Err(error) => {
            tracing::error!(%error, provider = name, "A provider sign-in failed.");
            // `GoogleSignInError.userMessage`, and its default.
            let shown = error.to_string();
            let message = if PROVIDER_SIGN_IN_USER_MESSAGES.contains(&shown.as_str()) {
                shown
            } else {
                format!("We could not sign you in with {name}. Please try again, or sign in with your email and password.")
            };
            return provider_message(
                &format!("We could not sign you in with {name}."),
                &message,
                is_mobile,
            );
        }
    };
    let now = Utc::now();
    let sign_in_again = sign_in_again_outcome(
        ("sign-in provider", name),
        read_state_requested_at(stored.sign_in_again_requested_at, now),
        auth_time,
        now,
    );
    finish_social_provider_sign_in(
        state,
        SocialSignInFinish {
            provider,
            email: &email,
            name: person.as_deref(),
            headers,
            meta,
            attribution: attribution.as_ref(),
            is_mobile,
            mobile_flow_id: mobile_flow_id.as_deref(),
            sign_in_again,
        },
    )
    .await
    .unwrap_or_else(|error| {
        tracing::error!(%error, provider = name, "A provider sign-in failed.");
        provider_message(
            &format!("We could not sign you in with {name}."),
            "Something went wrong. Please try again, or sign in with your email and password.",
            is_mobile,
        )
    })
}

/// What Google and Microsoft sign-ins tell a visitor about their own
/// account, rather than "please try again" (`GoogleSignInError` and
/// `MicrosoftSignInError`'s `userMessage`s).
pub(super) const PROVIDER_SIGN_IN_USER_MESSAGES: [&str; 5] = [
    "Your Google account did not share an email address with OneUptime. Please sign in with your email and password.",
    "Google has not verified your Google account's email address, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    "Your Google account uses an email address from another provider, which Google cannot confirm is still yours, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
    "Your Microsoft account did not share an email address with OneUptime. Please sign in with your email and password.",
    "Your organization's Microsoft account does not confirm this email address, so OneUptime cannot sign you in with it. Please sign in with your email and password.",
];

pub(super) fn build_provider_state_cookie(
    state: &IdentityAppState,
    provider: &SocialProvider,
    params: &OidcAuthParameters,
    protocol: HttpProtocol,
    is_mobile: bool,
    mobile_flow_id: Option<String>,
    sign_in_again_requested_at: Option<i64>,
) -> Result<BuiltCookie, AuthError> {
    let payload = OidcStateCookiePayload {
        state: params.state.clone(),
        nonce: params.nonce.clone(),
        code_verifier: params.code_verifier.clone(),
        is_mobile,
        mobile_flow_id,
        sign_in_again_requested_at,
    };
    let key = &state.config.token_signing_key;
    let claims = crate::crypto_tokens::to_claim_map(&payload)?;
    let signed = JsonWebToken::sign_json_payload(key, claims, OIDC_STATE_COOKIE_TTL_SECONDS, None)?;
    Ok(
        BuiltCookie::new(provider.state_cookie_name(), signed, protocol)
            .http_only(true)
            .path(provider.state_cookie_path())
            .max_age(OIDC_STATE_COOKIE_TTL_SECONDS),
    )
}

/// Where Continue with Google or Sign in with Microsoft trades its code,
/// and whose ID tokens it takes.
pub(super) struct SocialProvider {
    /// The provider's name, as its pages give it.
    name: &'static str,
    /// Its part of every address and of its state cookie's name, and what
    /// the Dashboard's mark of a sign-up with it names it
    /// (`SignedUpWithGoogle`, `SignedUpWithMicrosoft`).
    path: &'static str,
    token_url: &'static str,
    jwks_url: &'static str,
    /// The issuers its ID tokens name; none for Microsoft, whose every
    /// tenant is its own (`MicrosoftSignIn::read_identity` checks it).
    issuers: &'static [&'static str],
    /// The address and name a verified ID token of its signs in, read by
    /// its own rules, for the sign-in whose nonce is given.
    read_identity: ReadProviderIdentity,
}

pub(super) type ReadProviderIdentity =
    fn(&serde_json::Map<String, Value>, &str) -> Result<(String, Option<String>), AuthError>;

impl SocialProvider {
    /// The cookie that holds a sign-in's state while the visitor is at the
    /// provider.
    fn state_cookie_name(&self) -> String {
        format!("oneuptime-{}-sign-in", self.path)
    }

    /// Where that cookie is sent: the provider's own routes.
    fn state_cookie_path(&self) -> String {
        format!("/identity/{}", self.path)
    }
}

pub(super) const GOOGLE: SocialProvider = SocialProvider {
    name: "Google",
    path: "google",
    token_url: "https://oauth2.googleapis.com/token",
    jwks_url: "https://www.googleapis.com/oauth2/v3/certs",
    issuers: crate::oidc::GOOGLE_ISSUERS,
    read_identity: |claims, nonce| {
        GoogleSignIn::read_identity(claims, nonce).map(|identity| (identity.email, identity.name))
    },
};

pub(super) const MICROSOFT: SocialProvider = SocialProvider {
    name: "Microsoft",
    path: "microsoft",
    token_url: "https://login.microsoftonline.com/common/oauth2/v2.0/token",
    jwks_url: "https://login.microsoftonline.com/common/discovery/v2.0/keys",
    issuers: &[],
    read_identity: |claims, nonce| {
        MicrosoftSignIn::read_identity(claims, nonce)
            .map(|identity| (identity.email, identity.name))
    },
};

/// The verified claims of the ID token `provider` trades `code` for, for
/// the sign-in `stored` holds the state of. The token is read as Node's
/// `RemoteJwtVerifier` reads it: signed with RS256, by the key it names
/// ([`crate::oidc::provider_signing_keys`]).
pub(super) async fn exchange_provider_code_for_claims(
    state: &IdentityAppState,
    provider: &SocialProvider,
    client: &ProviderClient<'_>,
    code: &str,
    stored: &OidcStateCookiePayload,
) -> Result<serde_json::Map<String, Value>, AuthError> {
    let SocialProvider {
        token_url,
        jwks_url,
        ..
    } = provider;
    let body = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client_id", client.client_id)
        .append_pair("client_secret", client.client_secret)
        .append_pair("grant_type", "authorization_code")
        .append_pair("code", code)
        .append_pair("redirect_uri", client.redirect_uri)
        .append_pair("code_verifier", &stored.code_verifier)
        .finish();
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        http::header::CONTENT_TYPE,
        HeaderValue::from_static("application/x-www-form-urlencoded"),
    );
    let tok_resp = state
        .oidc_fetcher
        .fetch(
            http::Method::POST,
            token_url,
            hdrs,
            Some(bytes::Bytes::from(body)),
        )
        .await?;
    let tok_json: Value = serde_json::from_slice(&tok_resp.body)
        .map_err(|_| AuthError::BadData("Invalid token endpoint response.".to_string()))?;
    let id_token = tok_json["id_token"]
        .as_str()
        .ok_or_else(|| AuthError::BadData("Missing id_token.".to_string()))?;
    let jwks_resp = state
        .oidc_fetcher
        .fetch(http::Method::GET, jwks_url, HeaderMap::new(), None)
        .await?;
    let jwks: crate::oidc::JwkSet = serde_json::from_slice(&jwks_resp.body)
        .map_err(|_| AuthError::BadData("Invalid JWKS response.".to_string()))?;
    let name = provider.name;
    let keys = crate::oidc::provider_signing_keys(id_token, &jwks).map_err(|refusal| {
        AuthError::BadData(format!("The {name} ID token is not valid: {refusal}"))
    })?;
    crate::oidc::verify_asymmetric_id_token(
        id_token,
        &keys,
        &crate::oidc::IdTokenValidation {
            allowed_algs: &["RS256".to_string()],
            expected_issuers: provider.issuers,
            expected_audience: client.client_id,
            expected_nonce: Some(&stored.nonce),
            clock_tolerance_seconds: crate::oidc::ID_TOKEN_CLOCK_TOLERANCE_SECONDS,
            now: None,
        },
    )
}

pub(super) struct SocialSignInFinish<'a> {
    pub(super) provider: &'a SocialProvider,
    pub(super) email: &'a str,
    pub(super) name: Option<&'a str>,
    pub(super) headers: &'a HeaderMap,
    pub(super) meta: &'a RequestMeta,
    pub(super) attribution: Option<&'a SignUpAttribution>,
    pub(super) is_mobile: bool,
    pub(super) mobile_flow_id: Option<&'a str>,
    pub(super) sign_in_again: Option<SessionSignInAgain>,
}

pub(super) async fn finish_social_provider_sign_in(
    state: &IdentityAppState,
    finish: SocialSignInFinish<'_>,
) -> Result<Response, AuthError> {
    let SocialSignInFinish {
        provider,
        email,
        name,
        headers,
        meta,
        attribution,
        is_mobile,
        mobile_flow_id,
        sign_in_again,
    } = finish;
    let provider_name = provider.name;
    let settings = state.store.get_global_settings().await?;
    let existing = state.store.find_user_by_email(email).await?;
    // `mayProviderSignInCreateAccount`: never the server's first account.
    let awaiting_first =
        !state.config.is_billing_enabled && state.store.is_awaiting_first_account().await?;

    let decision = evaluate_provider_sign_in_gate(
        provider_name,
        ProviderSignInAccountCheck {
            is_sso_required: settings.is_sso_required,
            awaiting_first_account: awaiting_first,
            disable_signup: settings.disable_signup,
        },
        existing.as_ref().map(|u| ExistingProviderUser {
            is_blocked: u.is_blocked,
            enable_two_factor_auth: u.enable_two_factor_auth,
            is_master_admin: u.is_master_admin,
        }),
    );

    if let ProviderSignInDecision::Refuse { title, message } = decision {
        return Ok(provider_message(&title, &message, is_mobile));
    }
    // Past the gate, an address with an account signs in as it
    // (SignInExisting) and one with none gets one (CreateAndSignIn).
    let is_new_account = existing.is_none();
    // OneUptime Cloud makes no account at a disposable email service
    // (`DisposableEmailDomain`), and no server makes one at a domain its
    // master admin blocked (`email_domain_blocklist`): a Google or Microsoft
    // account can be made for any address, a disposable one too. Nor does a
    // first sign-in open one that was made there for somebody.
    let refusal = opening_refusal(state, &settings, email, existing.as_ref()).await?;
    if let Some(refusal) = refusal {
        return Ok(provider_message(
            DISPOSABLE_EMAIL_SIGN_IN_TITLE,
            refusal,
            is_mobile,
        ));
    }
    let mut user = match existing {
        Some(user) => user,
        None => create_sso_or_provider_user(state, email, name, attribution).await?,
    };

    let sign_in_method = if provider.path == "google" {
        SignInMethod::Google
    } else {
        SignInMethod::Microsoft
    };
    let sign_in = SessionSignIn {
        method: sign_in_method,
        second_factor: None,
        sso_provider_name: None,
        sso_provider_id: None,
        sso_project_id: None,
        sign_in_again,
    };
    let device = extract_device_info(headers, None);
    let app = if is_mobile {
        match take_app_request(state, mobile_flow_id).await {
            Ok(asked) => Some(asked),
            Err(link) => return found(&link),
        }
    } else {
        None
    };
    // The provider vouches for the address, as it does for a new account's.
    let gone = confirm_proved_address(state, &mut user).await?;
    let (session, access_token, cookies) =
        issue_user_session(state, &user, true, headers, meta, device, Some(sign_in)).await?;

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
            sso_token: None,
            project_id: None,
        };
        return respond_to_mobile_sso_success(state, &asked, gone, &user, &sign_in).await;
    }

    // A sign-up, which the Dashboard reports (`SignedUpWithQueryParam`).
    let to = if is_new_account {
        format!("/dashboard?signed_up_with={}", provider.path)
    } else {
        "/dashboard".to_string()
    };
    arrive(state, gone, &user, &to, &cookies).await
}

// ============================================================================
// A sign-in a marketplace vouches for (Sign in from Vercel)
// ============================================================================

/// The account a sign-in a cloud marketplace vouches for signs in as (`VercelSignIn`'s
/// `findOrCreateUser`), or why there is none. Printing it prints no secret of the account's.
#[derive(Clone, Debug)]
pub enum MarketplaceAccount {
    /// The account at the address the marketplace verified, or a new one there.
    Found(Box<UserRecord>),
    /// No account to sign in: the page's title and words, which say why.
    Refused {
        /// The page's title.
        title: String,
        /// What it says.
        message: String,
    },
}

impl MarketplaceAccount {
    fn refused(title: &str, message: impl Into<String>) -> Self {
        Self::Refused {
            title: title.to_string(),
            message: message.into(),
        }
    }
}

/// What a sign-in a cloud marketplace vouches for asks of the identity routes (the Enterprise
/// Edition's Sign in from Vercel, Node's `ee/Server/CloudMarketplace/API/VercelSignIn.ts`): the
/// server's sign-in rule, the account at a verified address - a new one where sign-up is open -
/// and a session. The marketplace's own checks (its token, the person's place in its team) are
/// the caller's.
impl IdentityAppState {
    /// Whether the whole server requires single sign-on (`SsoRequiredSignIn.isSsoRequired`): a
    /// marketplace's sign-in is not single sign-on, and signs nobody in then.
    pub async fn is_sso_required(&self) -> Result<bool, AuthError> {
        Ok(self.store.get_global_settings().await?.is_sso_required)
    }

    /// The account at `email`, an address the marketplace verified (`findOrCreateUser`): one
    /// that is blocked is refused; with none, a new account (its address verified, a random
    /// password) where sign-up is open. Where the address's domain is refused for an account, none
    /// is made, nor is one opened that was made there for somebody ([`opening_refusal`]).
    pub async fn marketplace_account(
        &self,
        email: &str,
        name: Option<&str>,
    ) -> Result<MarketplaceAccount, AuthError> {
        let existing = self.store.find_user_by_email(email).await?;
        if existing.as_ref().is_some_and(|user| user.is_blocked) {
            return Ok(MarketplaceAccount::refused(
                "Account blocked.",
                USER_BLOCKED_MESSAGE,
            ));
        }
        let settings = self.store.get_global_settings().await?;
        if existing.is_none() && settings.disable_signup {
            return Ok(MarketplaceAccount::refused(
                "Sign up is disabled.",
                "Sign up is disabled on this OneUptime server. Please contact your server admin.",
            ));
        }
        let refusal = opening_refusal(self, &settings, email, existing.as_ref()).await?;
        if let Some(refusal) = refusal {
            return Ok(MarketplaceAccount::refused(
                DISPOSABLE_EMAIL_SIGN_IN_TITLE,
                refusal,
            ));
        }
        if let Some(existing) = existing {
            return Ok(MarketplaceAccount::Found(Box::new(existing)));
        }
        Ok(MarketplaceAccount::Found(Box::new(
            create_sso_or_provider_user(self, email, name, None).await?,
        )))
    }

    /// Whether `user` signs in with its password - and its second factor where it has one -
    /// rather than from a marketplace (`user.enableTwoFactorAuth || user.isMasterAdmin`): an
    /// account with two-factor authentication, or the server's master-admin requirement, and a
    /// master admin's.
    pub async fn signs_in_with_password(&self, user: &UserRecord) -> Result<bool, AuthError> {
        Ok(user.is_master_admin || requires_two_factor(self, user).await?)
    }

    /// A session for `user`, signed in by `method`, from the request whose `headers`, `uri`
    /// and `peer` are given (`UserSessionService.createSession`, `CookieUtil.setUserCookie`):
    /// the redirect to `to` that sets its cookies. The marketplace vouches for its address, which
    /// is confirmed where it waits for that ([`confirm_proved_address`]).
    pub async fn sign_in_and_redirect(
        &self,
        user: &UserRecord,
        method: SignInMethod,
        headers: &HeaderMap,
        uri: &Uri,
        peer: Option<SocketAddr>,
        to: &str,
    ) -> Result<Response, AuthError> {
        let peer = peer.map(|address| address.ip());
        let hops = self.attempt_limits.trusted_proxy_hops();
        let client_ip = self.attempt_limits.resolve_client_ip(headers, peer);
        let meta = RequestMeta {
            cookie_protocol: request_cookie_protocol(&self.config, headers, Some(uri), hops),
            origin: request_origin(headers, client_ip.clone(), &self.trusted_geo_headers),
            client_ip,
        };
        let device = extract_device_info(headers, None);
        let sign_in = SessionSignIn::simple(method);
        let mut user = user.clone();
        let gone = confirm_proved_address(self, &mut user).await?;
        let (_, _, cookies) =
            issue_user_session(self, &user, true, headers, &meta, device, Some(sign_in)).await?;
        arrive(self, gone, &user, to, &cookies).await
    }
}

/// What the mobile app asked with when it started the sign-in `flow_id`, or the link that tells
/// it why this one cannot go on: it is not one of its own, has run out, or cannot be read. Taken
/// before the address is confirmed, so that who cannot be handed to the app loses nothing.
///
/// Legacy non-PKCE redirects carrying plaintext session tokens in the URL query string are
/// rejected so refresh/access tokens are never exposed in deep-link URLs or browser history.
pub(super) async fn take_app_request(
    state: &IdentityAppState,
    flow_id: Option<&str>,
) -> Result<MobileSsoHandOffRequest, String> {
    let expired =
        |said| MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_EXPIRED_ERROR, Some(said));
    let Some(flow_id) = flow_id.filter(|id| !id.is_empty()) else {
        return Err(expired(crate::oidc::MOBILE_SSO_APP_TOO_OLD_MESSAGE));
    };
    let taken = MobileSsoHandOff::take_flow(state.challenges.as_ref(), flow_id).await;
    taken
        .map_err(|error| failed_hand_off(&error))?
        .ok_or_else(|| expired(MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE))
}

/// The app's link that says that a sign-in could not be handed to it, for `error`.
fn failed_hand_off(error: &AuthError) -> String {
    let said = error.to_string();
    let said = match said.as_str() {
        "" => MOBILE_SSO_HAND_OFF_EXPIRED_MESSAGE,
        said => said,
    };
    MobileSsoHandOff::build_error_url(MOBILE_SSO_HAND_OFF_FAILED_ERROR, Some(said))
}

/// Finishes the mobile sign-in that the app `asked` for by sending its browser to the app's
/// custom-scheme deep link (`respondToMobileSsoSuccess` in `MobileSso.ts`), with a one-time PKCE
/// code for `sign_in`. Who has to read first what has `gone` from the account goes on from there
/// ([`arrive`]), so the code waits as long as the app does.
pub(super) async fn respond_to_mobile_sso_success(
    state: &IdentityAppState,
    asked: &MobileSsoHandOffRequest,
    gone: Gone,
    user: &UserRecord,
    sign_in: &MobileSsoSignIn,
) -> Result<Response, AuthError> {
    let ttl = match gone {
        Gone::Nothing => MOBILE_SSO_CODE_TTL,
        _ => MOBILE_SSO_FLOW_TTL,
    };
    let code = MobileSsoHandOff::create_authorization_code(
        state.challenges.as_ref(),
        asked,
        sign_in,
        &state.rp.origin,
        ttl,
    );
    let link = match code.await {
        Ok((_, link)) => link,
        Err(error) => failed_hand_off(&error),
    };
    arrive(state, gone, user, &link, &[]).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::oidc::{MobileSsoHandOffRequest, SsrfGuardedOidcHttpFetcher};
    use crate::passkeys::{ChallengeStore, InMemoryChallengeStore};
    use crate::store::{GlobalAuthSettings, InMemoryIdentityStore, UserRecord};
    use crate::{AuthConfig, HttpProtocol};
    use async_trait::async_trait;
    use http::{HeaderMap, Uri};
    use std::sync::Arc;
    use std::time::Duration;

    fn test_user(id: &str, email: &str, name: &str) -> UserRecord {
        UserRecord {
            id: id.to_string(),
            email: email.to_string(),
            name: name.to_string(),
            timezone: None,
            clock_format: None,
            language: None,
            profile_pic_id: None,
            password_hash: String::new(),
            password_salt: None,
            is_password_generated: false,
            is_email_verified: false,
            is_blocked: false,
            is_master_admin: false,
            enable_two_factor_auth: false,
            reset_password_token: None,
            reset_password_expires_at: None,
            magic_link_token: None,
            magic_link_expires_at: None,
        }
    }

    #[derive(Debug)]
    struct FailSetStore;

    #[async_trait]
    impl ChallengeStore for FailSetStore {
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), AuthError> {
            Err(AuthError::Internal("set failed".to_string()))
        }
        async fn set_nx(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, AuthError> {
            Err(AuthError::Internal("set_nx failed".to_string()))
        }
        async fn get(&self, _key: &str) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal(String::new()))
        }
        async fn take(&self, _key: &str) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal(String::new()))
        }
        async fn take_if_json_matches(
            &self,
            _key: &str,
            _expected: &[(&str, &str)],
        ) -> Result<Option<String>, AuthError> {
            Err(AuthError::Internal(String::new()))
        }
        async fn take_if_equals(&self, _key: &str, _expected: &str) -> Result<bool, AuthError> {
            Err(AuthError::Internal(String::new()))
        }
    }

    #[derive(Debug)]
    struct FailCreateCodeStore {
        inner: InMemoryChallengeStore,
    }

    #[async_trait]
    impl ChallengeStore for FailCreateCodeStore {
        async fn set(&self, _key: &str, _value: String, _ttl: Duration) -> Result<(), AuthError> {
            Err(AuthError::Internal(String::new()))
        }
        async fn set_nx(
            &self,
            _key: &str,
            _value: String,
            _ttl: Duration,
        ) -> Result<bool, AuthError> {
            Err(AuthError::Internal(String::new()))
        }
        async fn get(&self, key: &str) -> Result<Option<String>, AuthError> {
            self.inner.get(key).await
        }
        async fn take(&self, key: &str) -> Result<Option<String>, AuthError> {
            self.inner.take(key).await
        }
        async fn take_if_json_matches(
            &self,
            key: &str,
            expected: &[(&str, &str)],
        ) -> Result<Option<String>, AuthError> {
            self.inner.take_if_json_matches(key, expected).await
        }
        async fn take_if_equals(&self, key: &str, expected: &str) -> Result<bool, AuthError> {
            self.inner.take_if_equals(key, expected).await
        }
    }

    #[tokio::test]
    async fn marketplace_sign_in_and_mobile_sso_handoff_cover_all_branches(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryIdentityStore::new());
        let challenges = Arc::new(InMemoryChallengeStore::new());
        let fetcher = Arc::new(SsrfGuardedOidcHttpFetcher::from_env(
            &ou_config::EnvSource::new(),
        ));
        let mut cfg = AuthConfig::new("oneuptime.example.com", HttpProtocol::Https, "secret");
        cfg.is_billing_enabled = true;
        let state = IdentityAppState::new(
            cfg.clone(),
            store.clone(),
            challenges.clone(),
            fetcher.clone(),
        )?;

        assert!(!state.is_sso_required().await?);
        store.set_global_settings(GlobalAuthSettings {
            is_sso_required: true,
            ..GlobalAuthSettings::default()
        });
        assert!(state.is_sso_required().await?);
        store.set_global_settings(GlobalAuthSettings::default());

        let mut blocked = test_user("u-blk", "blk@example.com", "Blocked");
        blocked.is_blocked = true;
        store.upsert_user(blocked).await?;
        assert!(matches!(
            state
                .marketplace_account("blk@example.com", None)
                .await?,
            MarketplaceAccount::Refused { ref title, .. } if title == "Account blocked."
        ));

        // The marketplace vouches for the address an account waits to have confirmed, which it is
        // as its person is signed in: until then they may be refused. They go straight on, as on
        // the cloud an email tells them that the password went.
        let mut unverified = test_user("u-unv", "unv@example.com", "Unv");
        unverified.password_hash = "chosen".to_string();
        store.upsert_user(unverified).await?;
        let found = state.marketplace_account("unv@example.com", None).await?;
        let MarketplaceAccount::Found(waiting) = found else {
            return Err("expected the account".into());
        };
        assert!(!waiting.is_email_verified && waiting.password_hash == "chosen");
        let uri: Uri = "https://oneuptime.example/vercel/callback".parse()?;
        let (vercel, headers) = (SignInMethod::Vercel, HeaderMap::new());
        let signed_in =
            state.sign_in_and_redirect(&waiting, vercel, &headers, &uri, None, "/dashboard");
        assert_eq!(signed_in.await?.status(), StatusCode::FOUND);
        let kept = store.find_user_by_id("u-unv").await?.ok_or("account")?;
        assert!(kept.is_email_verified && kept.is_password_generated);
        // One that signs in with its password keeps it, and confirms its address by the link.
        let mut admin = test_user("u-adm", "adm@example.com", "Adm");
        admin.is_master_admin = true;
        admin.password_hash = "chosen".to_string();
        store.upsert_user(admin).await?;
        assert!(matches!(
            state.marketplace_account("adm@example.com", None).await?,
            MarketplaceAccount::Found(ref u) if u.password_hash == "chosen" && !u.is_email_verified
        ));

        let mut verified = test_user("u-ok", "ok@example.com", "Ok");
        verified.is_email_verified = true;
        store.upsert_user(verified.clone()).await?;
        assert!(matches!(
            state.marketplace_account("ok@example.com", None).await?,
            MarketplaceAccount::Found(ref u) if u.id == "u-ok"
        ));
        assert!(!state.signs_in_with_password(&verified).await?);
        let mut admin = verified.clone();
        admin.is_master_admin = true;
        assert!(state.signs_in_with_password(&admin).await?);

        store.set_global_settings(GlobalAuthSettings {
            disable_signup: true,
            ..GlobalAuthSettings::default()
        });
        assert!(matches!(
            state
                .marketplace_account("new@example.com", Some("New"))
                .await?,
            MarketplaceAccount::Refused { ref title, .. } if title == "Sign up is disabled."
        ));

        store.set_global_settings(GlobalAuthSettings {
            blocked_email_domains: Some("blocked.test".into()),
            ..GlobalAuthSettings::default()
        });
        assert!(matches!(
            state
                .marketplace_account("new@blocked.test", Some("New"))
                .await?,
            MarketplaceAccount::Refused { ref title, .. } if title == DISPOSABLE_EMAIL_SIGN_IN_TITLE
        ));

        store.set_global_settings(GlobalAuthSettings::default());
        let created = state
            .marketplace_account("brandnew@example.com", Some("Brand New"))
            .await?;
        let MarketplaceAccount::Found(new_user) = created else {
            return Err("expected created user".into());
        };
        let resp = state
            .sign_in_and_redirect(
                &new_user,
                SignInMethod::Vercel,
                &HeaderMap::new(),
                &uri,
                None,
                "/dashboard",
            )
            .await?;
        assert_eq!(resp.status(), StatusCode::FOUND);
        assert!(resp.headers().get(http::header::SET_COOKIE).is_some());

        let sign_in = MobileSsoSignIn {
            access_token: "tok".into(),
            refresh_token: "ref".into(),
            refresh_token_expires_at: "2030-01-01T00:00:00.000Z".into(),
            user_id: new_user.id.clone(),
            email: new_user.email.clone(),
            name: new_user.name.clone(),
            is_master_admin: false,
            global_sso_token: None,
            sso_token: None,
            project_id: None,
        };
        let expired = take_app_request(&state, Some("missing-flow-id")).await;
        assert!(expired.is_err_and(|link| link.contains(MOBILE_SSO_HAND_OFF_EXPIRED_ERROR)));

        let failing_state = IdentityAppState::new(
            cfg.clone(),
            store.clone(),
            Arc::new(FailSetStore),
            fetcher.clone(),
        )?;
        let valid_flow_id = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
        let fail_take = take_app_request(&failing_state, Some(valid_flow_id)).await;
        assert!(fail_take.is_err_and(|link| link.contains(MOBILE_SSO_HAND_OFF_FAILED_ERROR)));

        let asked = MobileSsoHandOffRequest {
            code_challenge: "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM".into(),
            code_challenge_method: "S256".into(),
            state: "a-sufficiently-long-pkce-state-value-for-mobile-sso-12345".into(),
        };
        let inner = InMemoryChallengeStore::new();
        let full = Arc::new(FailCreateCodeStore { inner });
        let fail_code_state = IdentityAppState::new(cfg, store, full, fetcher)?;
        let fail_code = respond_to_mobile_sso_success(
            &fail_code_state,
            &asked,
            Gone::Nothing,
            &new_user,
            &sign_in,
        );
        assert!(fail_code
            .await?
            .headers()
            .get(http::header::LOCATION)
            .and_then(|v| v.to_str().ok())
            .is_some_and(|loc| loc.contains(MOBILE_SSO_HAND_OFF_FAILED_ERROR)));

        Ok(())
    }
}
