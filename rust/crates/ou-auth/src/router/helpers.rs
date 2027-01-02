//! Shared HTTP, cookie, token, email, and permission helpers for the identity routers.

use super::*;
use ou_http_kit::header_texts;
use ou_security::request_body::BodyRefusal;

// ============================================================================
// Shared HTTP Helpers
// ============================================================================

/// An ID in a route's address. In capital letters it names the same record as in small ones, which
/// is how IDs are kept, compared and written into cookies and redirect addresses.
#[derive(Debug, Clone, Deserialize)]
#[serde(from = "String")]
pub(super) struct PathId(pub(super) String);

impl From<String> for PathId {
    fn from(id: String) -> Self {
        Self(id.to_ascii_lowercase())
    }
}

/// What Express's body parsers leave on `req.body`: a posted form's fields
/// as text (a field sent more than once as a list, as the `qs` parser lists
/// it), a JSON body as it is, and no fields (`{}`) for anything else.
///
/// A body is JSON here whenever the routes that take JSON read it as such, one of
/// `application/vnd.api+json` included: an attempt is counted for the account its route tries.
pub(crate) fn posted_fields(headers: &HeaderMap, body: &[u8]) -> Result<Value, AuthError> {
    let content_type = headers
        .get(http::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_ascii_lowercase();
    let media_type = content_type.split(';').next().unwrap_or_default().trim();
    if media_type == "application/x-www-form-urlencoded" {
        let mut fields = serde_json::Map::new();
        for (name, value) in url::form_urlencoded::parse(body) {
            let value = Value::String(value.into_owned());
            match fields.entry(name.into_owned()) {
                serde_json::map::Entry::Vacant(slot) => {
                    slot.insert(value);
                }
                serde_json::map::Entry::Occupied(mut slot) => match slot.get_mut() {
                    Value::Array(values) => values.push(value),
                    first => *first = Value::Array(vec![first.take(), value]),
                },
            }
        }
        return Ok(Value::Object(fields));
    }
    if is_json(media_type) {
        return serde_json::from_slice(body)
            .map_err(|_| AuthError::BadData(BodyRefusal::NotJson.to_string()));
    }
    Ok(Value::Object(serde_json::Map::new()))
}

/// Whether axum's `Json` reads a body of `media_type`, in small letters and without parameters: one
/// that has `json` on either side of its last `+`, or no `+`.
fn is_json(media_type: &str) -> bool {
    media_type
        .strip_prefix("application/")
        .is_some_and(|subtype| {
            let (name, suffix) = subtype.rsplit_once('+').unwrap_or((subtype, ""));
            name == "json" || suffix == "json"
        })
}

pub(super) fn payload_data(body: &Value) -> &Value {
    body.get("data").filter(|v| v.is_object()).unwrap_or(body)
}

pub(super) fn field_str<'a>(val: &'a Value, key: &str) -> Option<&'a str> {
    val.get(key).and_then(Value::as_str)
}

/// Node's `CaptchaUtil.verifyCaptcha` on a route that asks for one: the
/// token in `miscDataProps.captchaToken`, or else in `captchaToken`, checked
/// against hCaptcha with the caller's address while the server turns captcha
/// on (`CAPTCHA_ENABLED`). Node throws its refusal, so it is in `error`.
///
/// Without it a script signs up, and asks for sign-in links, as fast as it
/// likes: in December 2026 one person signed up to OneUptime Cloud again and
/// again with disposable inboxes, from a script, and used the trial project
/// each account made for abuse.
pub(super) async fn verify_captcha(
    state: &IdentityAppState,
    body: &Value,
    client_ip: Option<&str>,
) -> Result<(), Response> {
    let token = field_str(&body["miscDataProps"], "captchaToken")
        .filter(|token| !token.is_empty())
        .or_else(|| field_str(body, "captchaToken"));
    state
        .captcha
        .verify(token, client_ip)
        .await
        .map_err(|refusal| AuthError::BadData(refusal.to_string()).into_thrown_response())
}

/// The cookies of a request as Node reads them: every line of them, whatever bytes they hold. One
/// that another app on the same domain set in another alphabet hides none of OneUptime's.
pub(super) fn cookie_header(headers: &HeaderMap) -> String {
    header_texts(headers)
        .find_map(|(name, cookies)| (name == "cookie").then_some(cookies))
        .unwrap_or_default()
}

pub(super) fn request_cookies(headers: &HeaderMap) -> BTreeMap<String, String> {
    parse_cookie_header(&cookie_header(headers))
}

/// A refusal of a route that throws each of its refusals on Node: its words are answered in
/// `error` ([`AuthError::into_thrown_response`]).
pub(super) struct ThrownRefusal(AuthError);

impl From<AuthError> for ThrownRefusal {
    fn from(refusal: AuthError) -> Self {
        Self(refusal)
    }
}

impl IntoResponse for ThrownRefusal {
    fn into_response(self) -> Response {
        self.0.into_thrown_response()
    }
}

/// Adds `cookies` as `Set-Cookie` headers. Most are named after an ID in the request's address,
/// which may be no ID at all: a cookie whose name is none that a cookie can have is left out, as
/// Node never sets it. Values are percent-encoded where they need it.
pub(super) fn attach_cookies(mut resp: Response, cookies: &[BuiltCookie]) -> Response {
    let values = cookies
        .iter()
        .filter(|cookie| is_cookie_name(&cookie.name))
        .filter_map(|cookie| HeaderValue::from_str(&cookie.to_header_value()).ok());
    for val in values {
        resp.headers_mut().append(http::header::SET_COOKIE, val);
    }
    resp
}

pub(super) fn json_with_cookies(
    status: StatusCode,
    body: Value,
    cookies: &[BuiltCookie],
) -> Response {
    attach_cookies((status, Json(body)).into_response(), cookies)
}

/// Node's `Response.sendEmptySuccessResponse`: `200` with `{}`. What a reset
/// or sign-in link request answers for every address, the token going to the
/// account's inbox only: in the answer, it would let anyone sign in as
/// anyone (`Authentication.ts` `/forgot-password`, `/send-magic-link`).
pub(super) fn empty_success() -> Response {
    (StatusCode::OK, Json(json!({}))).into_response()
}

/// Express's `res.redirect(location)`, setting `cookies` as it goes.
pub(super) fn redirect_with_cookies(
    location: &str,
    cookies: &[BuiltCookie],
) -> Result<Response, AuthError> {
    found(location).map(|redirect| attach_cookies(redirect, cookies))
}

pub(super) async fn authenticate_session(
    state: &IdentityAppState,
    headers: &HeaderMap,
) -> Result<(UserRecord, UserSessionRecord), AuthError> {
    let cookies = request_cookies(headers);
    let token = cookies
        .get(cookie_names::USER_TOKEN)
        .map(String::as_str)
        .or_else(|| {
            headers
                .get(http::header::AUTHORIZATION)
                .and_then(|v| v.to_str().ok())
                .and_then(|s| {
                    s.strip_prefix("Bearer ")
                        .or_else(|| s.strip_prefix("bearer "))
                })
                .map(str::trim)
        })
        .ok_or_else(|| AuthError::NotAuthenticated("Authentication required.".to_string()))?;

    let claims: UserSessionClaims = JsonWebToken::decode_typed(
        &state.config.token_signing_key,
        token,
        JsonWebTokenPurpose::UserSession,
        DecodeOptions::default(),
    )
    .map_err(|_| AuthError::NotAuthenticated("AccessToken is invalid or expired".to_string()))?;

    let session = state
        .store
        .find_session_by_id(&claims.session_id)
        .await?
        .filter(|s| !s.is_revoked && s.user_id == claims.user_id)
        .ok_or_else(|| AuthError::NotAuthenticated("Session has ended.".to_string()))?;

    let lengths = state.session_lengths().await?;
    let (ends_at, reason) = session_end(&SessionFacts::of(&session), lengths.as_ref());
    if Utc::now() >= ends_at {
        return Err(AuthError::NotAuthenticated(reason.message().to_string()));
    }

    let user = state
        .store
        .find_user_by_id(&claims.user_id)
        .await?
        .filter(|u| !u.is_blocked)
        .ok_or_else(|| AuthError::NotAuthenticated("User not found or blocked.".to_string()))?;

    Ok((user, session))
}

/// Whether the browser that sent `headers` is signed in to the account `user_id`: by its access
/// token, or once that has run out by the refresh token that renews it.
pub(super) async fn is_signed_in_to(
    state: &IdentityAppState,
    headers: &HeaderMap,
    user_id: &str,
) -> Result<bool, AuthError> {
    let is_theirs = |id: &str| id.eq_ignore_ascii_case(user_id);
    match authenticate_session(state, headers).await {
        Ok((user, _)) => return Ok(is_theirs(&user.id)),
        Err(AuthError::NotAuthenticated(_)) => {}
        Err(error) => return Err(error),
    }
    let cookies = request_cookies(headers);
    let Some(token) = cookies.get(cookie_names::USER_REFRESH_TOKEN) else {
        return Ok(false);
    };
    let live = state.store.find_live_session_by_refresh_token(token);
    let Some(session) = live.await?.filter(|session| is_theirs(&session.user_id)) else {
        return Ok(false);
    };
    let lengths = state.session_lengths().await?;
    let (ends_at, _) = session_end(&SessionFacts::of(&session), lengths.as_ref());
    Ok(Utc::now() < ends_at.min(session.refresh_token_expires_at))
}

/// `AccessTokenService.refreshUserAllPermissions`, which Node's sign-ins
/// call before they make the session: `user`'s permissions built again in
/// every project they are in, for every server. A failure fails the
/// sign-in, as Node's does, and no session is made.
pub(crate) async fn refresh_all_permissions(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    let refreshed = state.permissions.refresh_all_permissions(&user.id).await;
    refreshed.map_err(|error| {
        tracing::error!(%error, "A person's permissions could not be built at sign-in: the sign-in fails.");
        AuthError::Internal(String::new())
    })
}

fn user_agent_of(headers: &HeaderMap) -> Option<String> {
    let user_agent = headers.get(http::header::USER_AGENT)?.to_str().ok()?;
    Some(user_agent.to_string())
}

/// Whether a sign-in to the account comes from a kind of device, or from a country, that none of
/// the sessions kept of it was signed in to from. Asked before the sign-in has a session of its
/// own. The first sign-in is from nowhere new, and a past that cannot be read stops nobody.
async fn is_from_somewhere_new(
    state: &IdentityAppState,
    user_id: &str,
    headers: &HeaderMap,
    origin: &RequestOrigin,
) -> bool {
    let here = SignedInFrom {
        user_agent: user_agent_of(headers),
        location: origin.location.clone(),
    };
    let is_new = async {
        let before = state.store.signed_in_from(user_id).await?;
        if before.is_empty() {
            return state.store.has_been_signed_in_to(user_id).await;
        }
        Ok(!here.is_known_from(&before))
    };
    is_new.await.unwrap_or_else(|error: AuthError| {
        tracing::error!(%error, "Where an account was signed in to from before could not be read: its owner is not told of a sign-in.");
        false
    })
}

pub(super) async fn issue_user_session(
    state: &IdentityAppState,
    user: &UserRecord,
    is_global_login: bool,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: Option<SessionSignIn>,
) -> Result<(UserSessionRecord, String, Vec<BuiltCookie>), AuthError> {
    let (session, access_token, cookies, _lengths) = issue_user_session_with_lengths(
        state,
        user,
        is_global_login,
        headers,
        meta,
        device,
        sign_in,
    )
    .await?;
    Ok((session, access_token, cookies))
}

pub(super) async fn issue_user_session_with_lengths(
    state: &IdentityAppState,
    user: &UserRecord,
    is_global_login: bool,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: Option<SessionSignIn>,
) -> Result<
    (
        UserSessionRecord,
        String,
        Vec<BuiltCookie>,
        Option<SessionLengths>,
    ),
    AuthError,
> {
    // Read before the session is written (`UserSessionService.createSession`):
    // a sign-in whose session lengths cannot be read is refused rather than
    // handed a session that would outlive them.
    let lengths = state.session_lengths().await?;
    let ends = |sign_in: &SessionSignIn| ends_with_a_new_password(state, sign_in);
    let password_read = sign_in.as_ref().is_some_and(ends);
    let password_read = password_read.then(|| user.stored_password());
    let session = state
        .store
        .create_session_with_options(CreateSessionInput {
            user_id: user.id.clone(),
            is_global_login,
            user_agent: user_agent_of(headers),
            ip_address: meta.client_ip.clone(),
            device,
            sign_in,
            origin: Some(meta.origin.clone()),
            password_read,
        })
        .await?;

    let facts = SessionFacts::of(&session);
    let access_token_ttl = access_token_lifetime_in_seconds(&facts, lengths.as_ref(), Utc::now());
    let access_token = JsonWebToken::sign_user_login_token(
        &state.config.token_signing_key,
        &UserSessionClaims {
            user_id: user.id.clone(),
            email: user.email.clone(),
            name: user.name.clone(),
            timezone: user.timezone.clone(),
            is_master_admin: user.is_master_admin,
            is_global_login,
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

    let cookies = build_user_session_cookies(&UserSessionCookieInput {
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

    Ok((session, access_token, cookies, lengths))
}

/// Whether a new password ends what `sign_in` came by, and the sign-in with it while it is under
/// way: the last password, a link that was emailed before it, what its person agreed to of a
/// project's single sign-on on OneUptime Cloud, and the passkeys of an account whose address
/// nobody had proved. Everybody else goes by what somebody outside says of them, which stands.
fn ends_with_a_new_password(state: &IdentityAppState, sign_in: &SessionSignIn) -> bool {
    match sign_in.method {
        SignInMethod::Password | SignInMethod::SignInLink | SignInMethod::Passkey => true,
        SignInMethod::Saml | SignInMethod::OpenIdConnect => {
            state.config.is_billing_enabled && sign_in.sso_project_id.is_some()
        }
        SignInMethod::Google | SignInMethod::Microsoft | SignInMethod::Vercel => false,
    }
}

/// The account a second step proves again: by the sign-in link it carries
/// again (`magicLinkToken`, spent only once every step has passed), or by
/// its email and password, for `client`.
pub(super) async fn verify_primary_credentials(
    state: &IdentityAppState,
    data: &Value,
    client: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    match read_magic_link_token(data) {
        Some(token) => link_account_that_may_sign_in(state, &token, origin).await,
        None => verify_password_credentials(state, data, client, origin).await,
    }
}

/// The account whose live sign-in link `token` is
/// (`UserService.findByMagicLinkToken`), if it may sign in with one now: not
/// while sign-in links are turned off, not blocked, and not refused for
/// lack of single sign-on.
pub(super) async fn link_account_that_may_sign_in(
    state: &IdentityAppState,
    token: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    let settings = state.store.get_global_settings().await?;
    // While a master admin has sign-in links turned off, none signs anybody
    // in - one sent before they were turned off included, at every step -
    // and the link is not looked up.
    if settings.disable_magic_link_login {
        return Err(AuthError::BadData(
            MAGIC_LINK_TURNED_OFF_MESSAGE.to_string(),
        ));
    }
    let user = find_sign_in_link_account(state, token).await?;
    if user.password_hash.is_empty() {
        // Non-empty dummy so `spend_verification_time` actually runs scrypt (#16132).
        PasswordHash::spend_verification_time(
            "magic-link-timing-equalization",
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            WRONG_EMAIL_OR_PASSWORD_MESSAGE.to_string(),
        ));
    }
    let link = AttemptedSignIn::by(SignInMethod::SignInLink);
    if user.is_blocked {
        let reason = SignInFailureReason::AccountBlocked;
        state.record_failed_sign_in(&user.id, reason, link, origin);
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    if settings.is_sso_required && !user.is_master_admin {
        let reason = SignInFailureReason::SingleSignOnRequired;
        state.record_failed_sign_in(&user.id, reason, link, origin);
        return Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()));
    }
    Ok(user)
}

/// The account whose sign-in link `token` is, while the link works, or
/// Node's refusal of a link that does not: one that is not a token, is not
/// the account's latest, has been used, or has run out.
pub(super) async fn find_sign_in_link_account(
    state: &IdentityAppState,
    token: &str,
) -> Result<UserRecord, AuthError> {
    let hashed = hash_link_token(token, &state.config.encryption_secret);
    let user = state.store.find_user_by_magic_link_token(&hashed).await?;
    match user {
        Some(user) if is_link_live(user.magic_link_expires_at) => Ok(user),
        _ => Err(AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string())),
    }
}

/// Spends the sign-in link a second step carries again, if it carries one,
/// before the session the step finishes is issued, and says whether it did. The address it proved
/// is confirmed once nothing can refuse the step any more ([`confirm_proved_address`],
/// [`confirm_after_own_second_step`]).
pub(super) async fn spend_link_carried(
    state: &IdentityAppState,
    user: &mut UserRecord,
    data: &Value,
) -> Result<bool, AuthError> {
    let Some(token) = read_magic_link_token(data) else {
        return Ok(false);
    };
    let secret = &state.config.encryption_secret;
    spend_link_in(state.store.as_ref(), secret, user, &token).await?;
    Ok(true)
}

/// Confirms the address of `user`'s account, which a sign-in link has proved, once the account's
/// own second step has passed: who passed that made the account, so nothing of it goes.
pub(super) async fn confirm_after_own_second_step(
    state: &IdentityAppState,
    user: &mut UserRecord,
) -> Result<(), AuthError> {
    state.store.note_address_proved(&user.id).await?;
    confirm_proved_address(state, user).await?;
    Ok(())
}

/// Spends the sign-in link `token` that signs `user` in, so it signs in
/// once (`UserService.consumeMagicLinkToken`), and confirms the address it
/// proved ([`confirm_proved_address`]).
pub(super) async fn spend_sign_in_link(
    state: &IdentityAppState,
    user: &mut UserRecord,
    token: &str,
) -> Result<(), AuthError> {
    let secret = &state.config.encryption_secret;
    spend_link_in(state.store.as_ref(), secret, user, token).await?;
    confirm_proved_address(state, user).await?;
    Ok(())
}

/// [`spend_sign_in_link`] in `store`, whose links are hashed with `secret`.
pub(super) async fn spend_link_in(
    store: &dyn IdentityStore,
    secret: &str,
    user: &mut UserRecord,
    token: &str,
) -> Result<(), AuthError> {
    let hashed = hash_link_token(token, secret);
    if !store
        .consume_magic_link_token(&user.id, &hashed, Utc::now())
        .await?
    {
        return Err(AuthError::BadData(MAGIC_LINK_INVALID_MESSAGE.to_string()));
    }
    user.magic_link_token = None;
    user.magic_link_expires_at = None;
    Ok(())
}

/// Whether a link that stops working at `expires_at` still works.
pub(super) fn is_link_live(expires_at: Option<DateTime<Utc>>) -> bool {
    expires_at.is_some_and(|at| !has_expired(at, Utc::now()))
}

/// The account `data`'s email and password prove (what `/login` takes:
/// never a sign-in link), for `client`.
pub(super) async fn verify_password_credentials(
    state: &IdentityAppState,
    data: &Value,
    client: &str,
    origin: &RequestOrigin,
) -> Result<UserRecord, AuthError> {
    let settings = state.store.get_global_settings().await?;
    let email = request_fields::email(data, "email")?;
    let password = request_fields::password(data, "password")?;

    let user_opt = state.store.find_user_by_email(email).await?;
    let Some(mut user) = user_opt else {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            WRONG_EMAIL_OR_PASSWORD_MESSAGE.to_string(),
        ));
    };

    if user.password_hash.is_empty() {
        PasswordHash::spend_verification_time(
            password,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )?;
        return Err(AuthError::BadData(
            WRONG_EMAIL_OR_PASSWORD_MESSAGE.to_string(),
        ));
    }

    let outcome = PasswordHash::verify_with_rotation(
        password,
        &user.password_hash,
        user.password_salt.as_deref(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    // A failed attempt on this account, for the audit log of every project its person is a
    // member of (issue #6788), recorded once the answer has gone ([`FailedSignIns`]).
    let failed = |reason: SignInFailureReason| {
        let password = AttemptedSignIn::by(SignInMethod::Password);
        state.record_failed_sign_in(&user.id, reason, password, origin);
    };
    if !outcome.matched {
        failed(SignInFailureReason::WrongPassword);
        return Err(AuthError::BadData(
            WRONG_EMAIL_OR_PASSWORD_MESSAGE.to_string(),
        ));
    }
    if outcome.needs_upgrade {
        let user_id = user.id.as_str();
        let stored_hash = user.password_hash.as_str();
        let stored_salt = user.password_salt.as_deref();
        let stored = store_password_again(state, password, |hash, salt| async move {
            let store = state.store.as_ref();
            store
                .upgrade_password_hash(user_id, stored_hash, stored_salt, &hash, &salt)
                .await
        });
        if let Some(stored) = stored.await {
            (user.password_hash, user.password_salt) = (stored.hash, stored.salt);
        }
    }

    // `ExceptionMessages.UserBlocked`, then `SsoRequiredSignIn`: each a
    // `BadDataException`, told only to whoever proved the account.
    if user.is_blocked {
        failed(SignInFailureReason::AccountBlocked);
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    if settings.is_sso_required && !user.is_master_admin {
        failed(SignInFailureReason::SingleSignOnRequired);
        return Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()));
    }
    if !user.is_email_verified {
        failed(SignInFailureReason::EmailNotVerified);
        // The link is the "please verify" email a sign-up sends, so it is
        // counted with them: an address is sent so many in an hour, from
        // sign-ups and sign-ins together, however many clients ask.
        let kind = MessageKind::SignUpEmail;
        let limits = &state.message_limits;
        limits.assert_may_send(client, kind, &user.email).await?;
        send_verification_email(state, &user).await?;
        return Err(AuthError::BadData(UNVERIFIED_SIGN_IN_MESSAGE.to_string()));
    }
    Ok(user)
}

/// Stores a password a sign-in proved under a hash older than today's again,
/// hashed under today's, as Node's `verifyHashedColumnValue` does: `write`
/// stores the new hash and salt over only the hash and salt the sign-in
/// proved, and answers what is stored then. A write that fails is logged, not
/// refused, as Node logs it, and the sign-in goes on with the hash and salt it
/// read.
///
/// Answers what the sign-in goes on with in their place: these, or those that
/// another sign-in of the same moment stored first, for the same password.
pub(super) async fn store_password_again<W, F>(
    state: &IdentityAppState,
    password: &str,
    write: W,
) -> Option<StoredPassword>
where
    W: FnOnce(String, String) -> F,
    F: std::future::Future<Output = Result<Option<StoredPassword>, AuthError>>,
{
    let secret = &state.config.encryption_secret;
    let salt = PasswordHash::generate_salt();
    let stored = async move {
        let hash = PasswordHash::hash(password, &salt, secret)?;
        let Some(stored) = write(hash.clone(), salt).await? else {
            return Ok(None);
        };
        let (held, held_salt) = (&stored.hash, stored.salt.as_deref());
        let previous = state.config.previous_encryption_secret.as_deref();
        let is_this_one = *held == hash
            || PasswordHash::verify_with_rotation(password, held, held_salt, secret, previous)?
                .matched;
        Ok(is_this_one.then_some(stored))
    };
    stored.await.unwrap_or_else(|error: AuthError| {
        tracing::error!(%error, "A password could not be stored again under today's hash.");
        None
    })
}

/// Mails `user` a fresh link to verify their address, working for a day
/// (`AuthenticationEmail.sendVerificationEmail`): used for an existing
/// unverified account (e.g. after an admin or identity provider changed the
/// address), so it asks to verify the address without welcoming a new sign-up.
pub(super) async fn send_verification_email(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    let token = mint_email_link(state, user, VERIFY_EMAIL_LINK_EXPIRY_DAYS).await?;
    state
        .mailer
        .send(verification_email_message(
            state,
            user,
            AccountMailKind::VerifyEmail,
            &token,
        ))
        .await;
    Ok(())
}

/// Fallible verification email delivery for resend endpoints: removes the
/// minted link and answers 503 if the mail server refuses delivery, so the
/// resend fence is released and the caller can try again immediately.
pub(super) async fn try_send_verification_email(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    try_send_verification_email_of_kind(state, user, AccountMailKind::VerifyEmail).await
}

/// Fallible sign-up welcome verification link delivery for sign-up resend
/// endpoints.
pub(super) async fn try_send_sign_up_verification_email(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    try_send_verification_email_of_kind(state, user, AccountMailKind::SignUpWelcome).await
}

/// 503 error returned when a resend email cannot be delivered right now.
pub(super) fn verification_mail_unavailable() -> AuthError {
    let (_, message) = IdentityRateLimitBucket::VerificationEmailResend.refusal_messages();
    AuthError::ServiceUnavailable(message.to_string())
}

fn verification_email_message(
    state: &IdentityAppState,
    user: &UserRecord,
    kind: AccountMailKind,
    token: &str,
) -> AccountMail {
    let server = state.config.server_address();
    AccountMail {
        kind,
        to: user.email.clone(),
        subject: "Please verify email.".to_string(),
        link: Some(format!("{server}/accounts/verify-email/{token}")),
    }
}

async fn try_send_verification_email_of_kind(
    state: &IdentityAppState,
    user: &UserRecord,
    kind: AccountMailKind,
) -> Result<(), AuthError> {
    let token = mint_email_link(state, user, VERIFY_EMAIL_LINK_EXPIRY_DAYS).await?;
    let mail = verification_email_message(state, user, kind, &token);
    if let Err(error) = state.mailer.try_send(mail).await {
        tracing::warn!(%error, user_id = %user.id, "Verification email could not be delivered.");
        if let Err(cleanup) = state.store.delete_email_verification_token(&token).await {
            tracing::warn!(%cleanup, "Unsent email verification token could not be deleted.");
        }
        return Err(verification_mail_unavailable());
    }
    Ok(())
}

/// Whether `user`, who signs in with a password or an emailed link, takes a second step too:
/// their own two-factor authentication is on, or the server requires it of every master admin.
/// An account that single sign-on made is no exception here: no identity provider has a part in
/// these sign-ins. A project's single sign-on asks for the step once for each provider on
/// OneUptime Cloud, of whoever has one set up ([`has_second_step`]), and not on other servers.
pub(crate) async fn requires_two_factor(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    let account = TwoFactorRequirementAccount {
        is_master_admin: user.is_master_admin,
        enable_two_factor_auth: user.enable_two_factor_auth,
        is_password_generated: false,
    };
    if account.enable_two_factor_auth {
        return Ok(true);
    }
    if !MasterAdminTwoFactorRequirement::is_covered(account) {
        return Ok(false);
    }
    let settings = state.store.get_global_settings().await?;
    MasterAdminTwoFactorRequirement::is_required_of(account, || {
        Ok(settings.require_two_factor_for_master_admins)
    })
}

/// Whether `user` has a second step to be asked for before a project's single sign-on may sign
/// them in. Where it is on with nothing set up behind it, as after an administrator has reset it,
/// there is nothing to ask for: only a password or an emailed link sets one up.
pub(crate) async fn has_second_step(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    Ok(requires_two_factor(state, user).await?
        && second_step::is_set_up(state.store.as_ref(), &user.id).await?)
}

/// Refuses setting up a first second step at sign-in to anyone but the holder
/// of an account that must have one and has none
/// ([`second_step::assert_may_enrol`]). Every enrolment asks it first, at
/// each of its requests: a password, or a sign-in link, must never be enough
/// to put a second step of its holder's choosing on an account.
pub(super) async fn assert_may_enrol_second_step(
    state: &IdentityAppState,
    user: &UserRecord,
    data: &Value,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let is_required = requires_two_factor(state, user).await?;
    let allowed = second_step::assert_may_enrol(state.store.as_ref(), user, is_required).await;
    record_if_sso_manages(state, user, &allowed, primary_method_of(data), origin);
    allowed
}

/// A refusal because single sign-on manages `user`'s sign-in is a failed sign-in, filed as
/// single sign-on required; any other refusal, or a rule that could not be read, is not: nothing
/// was decided about the account (`assertMayEnrolASecondStep`).
pub(super) fn record_if_sso_manages(
    state: &IdentityAppState,
    user: &UserRecord,
    allowed: &Result<(), AuthError>,
    method: SignInMethod,
    origin: &RequestOrigin,
) {
    if matches!(allowed, Err(AuthError::BadData(message)) if message == second_step::SSO_MANAGED_SIGN_IN_MESSAGE)
    {
        let reason = SignInFailureReason::SingleSignOnRequired;
        state.record_failed_sign_in(&user.id, reason, AttemptedSignIn::by(method), origin);
    }
}

/// A security key's answer refused - not a store that failed - is a failed sign-in.
pub(super) fn record_if_key_refused(
    state: &IdentityAppState,
    user: &UserRecord,
    error: &AuthError,
    data: &Value,
    origin: &RequestOrigin,
) {
    if matches!(error, AuthError::BadData(_)) {
        let reason = SignInFailureReason::SecurityKeyNotAccepted;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, origin);
    }
}

/// How many authenticator apps that nobody has finished setting up yet an account keeps. A sign-in
/// can wait on a computer while its person begins another on their phone.
const UNFINISHED_APPS_KEPT: u32 = 5;

/// A new authenticator app that `user` is asked to enrol. Each sign-in has one of its own: anyone
/// who knows the password can begin one and see the secret of its app, which must not be the one
/// that the account's owner sets up in the end.
pub(super) async fn pending_totp_enrolment(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<TotpAuthenticatorRecord, AuthError> {
    state
        .store
        .delete_unverified_totp_authenticators(&user.id, UNFINISHED_APPS_KEPT - 1)
        .await?;
    let secret = generate_totp_secret();
    let pending = TotpAuthenticatorRecord {
        id: Uuid::new_v4().to_string(),
        user_id: user.id.clone(),
        name: SIGN_IN_AUTHENTICATOR_APP_NAME.to_string(),
        otp_url: totp_otp_url(&secret, &user.email),
        secret,
        is_verified: false,
    };
    state.store.save_totp_authenticator(pending.clone()).await?;
    Ok(pending)
}

/// New backup codes for an account that has no unspent ones, as they are
/// shown once (`UserTwoFactorBackupCodeService.generateForUserIfNone`); none
/// for an account that has some.
///
/// They sign the account in, so its owner is told of them at its address:
/// whoever set the second step up may be somebody else.
pub(super) async fn backup_codes_if_none(
    state: &IdentityAppState,
    user: &UserRecord,
    origin: &RequestOrigin,
) -> Result<Vec<String>, AuthError> {
    if state.store.count_unused_backup_codes(&user.id).await? > 0 {
        return Ok(Vec::new());
    }
    let generated = generate_backup_codes(&user.id, &state.config.encryption_secret);
    let hashes: Vec<String> = generated.iter().map(|(_, hash)| hash.clone()).collect();
    state.store.add_backup_codes(&user.id, &hashes).await?;
    let count = hashes.len();
    tell_owner(
        state,
        user,
        AccountSecurityEvent::BackupCodesCreated { count },
        origin,
    );
    Ok(generated.into_iter().map(|(display, _)| display).collect())
}

/// What an email in English tells `user` of the request it is about: when,
/// in their own time zone and on their own clock, and from where.
pub(super) fn written_for(user: &UserRecord, origin: &RequestOrigin) -> RequestOriginEmailVars {
    RequestOriginEmailVars::written_for(user.email_reader(), Some(origin), Utc::now())
}

/// The same for whoever OneUptime knows no time zone of, a private page's
/// reader: in UTC.
pub(super) fn asked_from(origin: &RequestOrigin) -> RequestOriginEmailVars {
    RequestOriginEmailVars::written_for(EmailReader::default(), Some(origin), Utc::now())
}

/// Emails `user` what was just done with their account from `origin`, after
/// the answer: nothing about the email changes what the caller is told.
pub(super) fn tell_owner(
    state: &IdentityAppState,
    user: &UserRecord,
    event: AccountSecurityEvent,
    origin: &RequestOrigin,
) {
    let mail = security_mail(&user.email, user, event, origin);
    send_after_answer(state, mail);
}

/// What tells `address` that `event` was done with `user`'s account, in the way they read a time.
pub(super) fn security_mail(
    address: &str,
    user: &UserRecord,
    event: AccountSecurityEvent,
    origin: &RequestOrigin,
) -> AccountSecurityMail {
    let language = user.language.clone();
    let language = language.filter(|_| event.is_in_readers_language());
    let reader = EmailReader {
        language: language.as_deref(),
        ..user.email_reader()
    };
    AccountSecurityMail {
        to: address.to_string(),
        event,
        origin: RequestOriginEmailVars::written_for(reader, Some(origin), Utc::now()),
        language,
    }
}

/// Sends `mail` once the request is answered, unless the job that sends it was queued with the
/// change it tells of ([`AccountMailer::job_of`]).
pub(super) fn send_unless_queued(state: &IdentityAppState, mail: AccountSecurityMail) {
    if state.mailer.job_of(&mail).is_none() {
        send_after_answer(state, mail);
    }
}

fn send_after_answer(state: &IdentityAppState, mail: AccountSecurityMail) {
    let mailer = Arc::clone(&state.mailer);
    state
        .after_answer
        .run(async move { mailer.send_security(mail).await });
}

/// The wrong codes in a row a code of `kind` makes of `user`'s, counted
/// before it is checked; or the answer to one that may not be checked now.
/// Asked only once the first step has passed ([`TwoFactorWrongCodes`]).
pub(super) async fn count_code(
    state: &IdentityAppState,
    user: &UserRecord,
    kind: TwoFactorCodeKind,
    data: &Value,
    origin: &RequestOrigin,
) -> Result<u64, Box<Response>> {
    let now = Utc::now().timestamp_millis();
    match state.wrong_codes.start_check(kind, &user.id, now).await {
        CodeCheck::Allowed {
            wrong_codes_in_a_row,
        } => Ok(wrong_codes_in_a_row),
        CodeCheck::Waiting { wait_seconds } => {
            // No code is checked while it waits: a failed sign-in all the same.
            let reason = SignInFailureReason::TooManyWrongCodes;
            let sign_in = AttemptedSignIn::by(primary_method_of(data));
            state.record_failed_sign_in(&user.id, reason, sign_in, origin);
            Err(Box::new(build_rate_limit_response(
                StatusCode::TOO_MANY_REQUESTS,
                &kind.waiting_message(wait_seconds),
                Some(wait_seconds),
            )))
        }
        CodeCheck::Unavailable => {
            let (_, unavailable) = IdentityRateLimitBucket::TwoFactor.refusal_messages();
            Err(Box::new(build_rate_limit_response(
                StatusCode::SERVICE_UNAVAILABLE,
                unavailable,
                None,
            )))
        }
    }
}

/// After a counted code that did not sign `user` in: once each next one
/// waits, its owner is told, at most once a day.
pub(super) async fn tell_owner_of_wrong_codes(
    state: &IdentityAppState,
    user: &UserRecord,
    in_a_row: u64,
    data: &Value,
    origin: &RequestOrigin,
) {
    if !state
        .wrong_codes
        .should_tell_owner(&user.id, in_a_row)
        .await
    {
        return;
    }
    tracing::warn!(user_id = %user.id, in_a_row, "Wrong two-factor codes in a row: each next code now waits.");
    let event = AccountSecurityEvent::WrongTwoFactorCodes {
        in_a_row,
        begun_with: match read_magic_link_token(data) {
            Some(_) => SignInBegunWith::EmailedLink,
            None => SignInBegunWith::Password,
        },
    };
    tell_owner(state, user, event, origin);
}

/// A sign-in's second step has passed and the sign-in is decided: the
/// account's wrong codes are forgotten, and two-factor authentication the
/// server alone asked of it is its own from now on
/// (`MasterAdminTwoFactorRequirement.turnOnForAccountSignedInWithIt`), so it
/// stays when the server stops asking. Never fails the sign-in.
pub(super) async fn finish_second_step(state: &IdentityAppState, user: &mut UserRecord) {
    state.wrong_codes.forget(&user.id).await;
    if user.enable_two_factor_auth {
        return;
    }
    let read = user.clone();
    let turned_on = async {
        if requires_two_factor(state, &read).await? {
            user.enable_two_factor_auth = true;
            state.store.update_user(&read, user).await?;
        }
        Ok::<(), AuthError>(())
    };
    if let Err(error) = turned_on.await {
        user.enable_two_factor_auth = false;
        tracing::error!(%error, user_id = %read.id, "Two-factor authentication could not be turned on for an account that signed in with it.");
    }
}

/// Which of the two is wrong is not said.
const WRONG_EMAIL_OR_PASSWORD_MESSAGE: &str = "Email or password does not match.";
/// Node's `TWO_FACTOR_MESSAGES` (Common/Types/Accounts/SignInMessages).
pub(super) const TWO_FACTOR_WRONG_CODE_MESSAGE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now.";
/// The same for an app that is being set up: the one in their hands may be of an earlier sign-in.
pub(super) const TWO_FACTOR_WRONG_NEW_APP_CODE_MESSAGE: &str =
    "That code is not right. Enter the 6-digit code your authenticator app shows now. If you added OneUptime to the app at an earlier sign-in, add it again from here: each sign-in sets up its own.";
pub(super) const TWO_FACTOR_WRONG_BACKUP_CODE_MESSAGE: &str =
    "That backup code is not right, or it was already used. Each backup code works once.";
pub(super) const TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE: &str =
    "This authenticator is no longer set up for your account. Go back and sign in again.";
/// A second step asked of an account that needs none.
pub(super) const TWO_FACTOR_NOT_ENABLED_MESSAGE: &str =
    "Two factor authentication is not enabled for this account.";
/// Node's `ExceptionMessages.UserBlocked`.
pub(super) const USER_BLOCKED_MESSAGE: &str =
    "Your account has been blocked. Please contact your administrator.";

pub(super) async fn finish_login_response(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: SessionSignIn,
) -> Result<Response, AuthError> {
    if requires_two_factor(state, user).await? {
        return second_step_answer(state, user, sign_in.method, &meta.origin).await;
    }
    sign_in_answer(state, user, headers, meta, device, sign_in, None).await
}

/// A value of one of Node's types, as its JSON carries it.
pub(super) fn typed(kind: &str, value: &str) -> Value {
    json!({ "_type": kind, "value": value })
}

/// The account as the sign-in pages and the mobile app read it:
/// `BaseModel.toJSON(UserResponse.toResponseUser(user), User)`, with
/// Node's `_miscData` beside it, if any (`Response.sendEntityResponse`).
pub(super) fn user_answer(user: &UserRecord, misc: Option<Value>) -> Value {
    let mut answer = json!({
        "_id": user.id,
        "name": (!user.name.is_empty()).then(|| typed("Name", &user.name)),
        "email": typed("Email", &user.email),
        "isEmailVerified": user.is_email_verified,
        "profilePictureId": user.profile_pic_id.as_deref().map(|id| typed("ObjectID", id)),
        "timezone": user.timezone,
        "clockFormat": user.clock_format,
        "isMasterAdmin": user.is_master_admin,
        "enableTwoFactorAuth": user.enable_two_factor_auth,
    });
    if let Some(misc) = misc {
        answer["_miscData"] = misc;
    }
    answer
}

/// What a password or sign-in link that needs a second step is answered
/// (`login`): the authenticator apps and security keys to pick from, and how
/// many backup codes are left - left out when they cannot be counted, which
/// is unknown, not none; or, with none set up, the authenticator app to
/// enrol. No session is made.
pub(super) async fn second_step_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    method: SignInMethod,
    origin: &RequestOrigin,
) -> Result<Response, AuthError> {
    let keys = state.store.list_webauthn_credentials(&user.id).await?;
    let authenticators = state.store.list_totp_authenticators(&user.id).await?;
    if keys.is_empty() && !authenticators.iter().any(|a| a.is_verified) {
        // Not while single sign-on manages the person's sign-in: they are told
        // to sign in with it, before anything is made for them.
        let allowed =
            second_step::assert_may_change_local_sign_in(state.store.as_ref(), user).await;
        record_if_sso_manages(state, user, &allowed, method, origin);
        allowed?;
        let pending = pending_totp_enrolment(state, user).await?;
        let mut misc = json!({
            "twoFactorEnrolmentRequired": true,
            "twoFactorAuthId": pending.id,
            "twoFactorOtpUrl": pending.otp_url,
        });
        // Only a server reached over HTTPS can run the phone's passkey prompt.
        if state.config.protocol.is_https() {
            misc["mobilePasskeyEnrolment"] = json!(true);
        }
        return Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response());
    }
    let totp: Vec<Value> = authenticators
        .iter()
        .filter(|a| a.is_verified)
        .map(|a| json!({ "_id": a.id, "name": a.name, "userId": typed("ObjectID", &a.user_id) }))
        .collect();
    let keys: Vec<Value> = keys
        .iter()
        .map(|k| {
            let user_id = typed("ObjectID", &k.user_id);
            json!({ "_id": k.id, "name": k.name, "isPasskey": k.is_passkey, "userId": user_id })
        })
        .collect();
    let mut misc = json!({ "totpAuthList": totp, "webAuthnList": keys });
    match state.store.count_unused_backup_codes(&user.id).await {
        Ok(count) => misc["backupCodeCount"] = json!(count),
        Err(error) => tracing::error!(%error, "Backup codes could not be counted."),
    }
    Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response())
}

/// A finished sign-in (`finalizeUserLogin`, then `sendEntityResponse`): the
/// session's cookies, and the account with the tokens a mobile app keeps
/// in `_miscData`. A sign-in that has just enrolled a second step shows
/// the backup codes it minted, once, or says the account has some already.
///
/// Somebody who got hold of a password signs in as its owner does. So when
/// nothing but the password said who it is, the owner is told of a sign-in
/// from somewhere new, after the answer.
pub(super) async fn sign_in_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
    sign_in: SessionSignIn,
    enrolment_codes: Option<Vec<String>>,
) -> Result<Response, AuthError> {
    refresh_all_permissions(state, user).await?;
    // A second step enrolled just now is of whoever knew the password.
    let is_password_alone = sign_in.method == SignInMethod::Password
        && (sign_in.second_factor.is_none() || enrolment_codes.is_some());
    let is_somewhere_new =
        is_password_alone && is_from_somewhere_new(state, &user.id, headers, &meta.origin).await;
    let (session, access_token, cookies) =
        issue_user_session(state, user, true, headers, meta, device, Some(sign_in)).await?;
    if is_somewhere_new {
        tell_owner(state, user, AccountSecurityEvent::NewSignIn, &meta.origin);
    }
    let mut misc = session_tokens(&session, &access_token);
    match enrolment_codes {
        Some(codes) if codes.is_empty() => misc["hasBackupCodes"] = json!(true),
        Some(codes) => misc["backupCodes"] = json!(codes),
        None => {}
    }
    Ok(json_with_cookies(
        StatusCode::OK,
        user_answer(user, Some(misc)),
        &cookies,
    ))
}

/// The tokens of a session made or renewed, as Node answers them.
pub(super) fn session_tokens(session: &UserSessionRecord, access_token: &str) -> Value {
    let expires_at = session.refresh_token_expires_at;
    json!({
        "accessToken": access_token,
        "refreshToken": session.refresh_token,
        "refreshTokenExpiresAt": expires_at.to_rfc3339_opts(SecondsFormat::Millis, true),
    })
}

/// A passkey sign-in's answer: Node's passkey sign-ins do not load
/// `enableTwoFactorAuth`, so the account they answer leaves it out.
pub(super) fn passkey_answer(
    user: &UserRecord,
    session: &UserSessionRecord,
    access_token: &str,
) -> Value {
    let mut answer = user_answer(user, Some(session_tokens(session, access_token)));
    let _ = answer
        .as_object_mut()
        .and_then(|fields| fields.remove("enableTwoFactorAuth"));
    answer
}

/// What a finished sign-up is answered (`signInNewAccount`): the account,
/// signed in by its cookies; or, when it must set up a second step first,
/// the account not signed in and told so (`SIGN_UP_TWO_FACTOR_REQUIRED_FIELD`),
/// for the sign-up page to send its person to sign in.
pub(super) async fn sign_up_answer(
    state: &IdentityAppState,
    user: &UserRecord,
    headers: &HeaderMap,
    meta: &RequestMeta,
    device: RequestDeviceInfo,
) -> Result<Response, AuthError> {
    if requires_two_factor(state, user).await? {
        let misc = json!({ "twoFactorAuthRequired": true });
        return Ok((StatusCode::OK, Json(user_answer(user, Some(misc)))).into_response());
    }
    refresh_all_permissions(state, user).await?;
    let (_, _, cookies) = issue_user_session(
        state,
        user,
        true,
        headers,
        meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Password)),
    )
    .await?;
    Ok(json_with_cookies(
        StatusCode::OK,
        user_answer(user, None),
        &cookies,
    ))
}
