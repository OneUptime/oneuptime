//! Core authentication, sign-up, invitations, password reset, magic link, and email verification handlers.

use super::*;
use crate::second_step::SSO_MANAGED_SIGN_IN_MESSAGE;

// ============================================================================
// 1. Core Auth, Account Lifecycle, 2FA & Passkey Handlers
// ============================================================================

/// The password step of a sign-in. Only this step asks for the captcha: its token works once,
/// so the second step cannot carry it again.
pub(super) async fn handle_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    // The first step of a sign-in with a password asks for the captcha; the
    // second steps, which carry the password again, do not (Node's `login`).
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let data = payload_data(&body);
    let user = verify_password_credentials(&state, data, &client, &meta.origin).await?;
    let device = extract_device_info(&headers, Some(&body));
    finish_login_response(
        &state,
        &user,
        &headers,
        &meta,
        device,
        SessionSignIn::simple(SignInMethod::Password),
    )
    .await
}

pub(super) async fn handle_login_with_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let token = read_magic_link_token(payload_data(&body)).unwrap_or_default();
    let mut user = link_account_that_may_sign_in(&state, &token, &meta.origin).await?;
    // A second step to come carries the link again, and spends it.
    if !requires_two_factor(&state, &user).await? {
        spend_sign_in_link(&state, &mut user, &token).await?;
    }
    let device = extract_device_info(&headers, Some(&body));
    finish_login_response(
        &state,
        &user,
        &headers,
        &meta,
        device,
        SessionSignIn::simple(SignInMethod::SignInLink),
    )
    .await
}

/// Node's `/signup`. On OneUptime's cloud, where an address is proved by
/// email (`EmailProvedSignUp.isProvedByEmail`), every address is answered
/// alike - "check your email" - before anything that depends on it is done,
/// and only then acted on ([`act_on_address`]): the answer and how long it
/// takes say nothing about whether the address has an account. A server
/// that does not prove addresses signs a new account in at once, and so
/// cannot avoid refusing a taken address as taken.
///
/// The answer carries what lets the "check your email" page ask for the
/// email again without a session: a resend token naming this sign-up's
/// attempt, never an account (`verificationEmailResendToken`), and how soon
/// it may (`verificationEmailResendAvailableInSeconds`). The browser keeps that token too
/// ([`sign_up_cookie`]): with it, the emailed link verifies the address by itself.
///
/// With the test-only seam on ([`AuthConfig::exposes_verification_code_for_e2e`]),
/// the address is acted on before the answer, and a new address's answer
/// carries its welcome's token (`emailVerificationToken`).
///
/// A self-hosted server's first account becomes its admin, and only with
/// the server's setup token in `miscDataProps.setupToken` (#12837): with it,
/// even while sign-up is turned off (`isFirstAdminSignUp`).
pub(super) async fn handle_signup(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let settings = state.store.get_global_settings().await?;
    // While the server requires single sign-on, a sign-up makes no account:
    // one is made by signing in with SSO, or by an invitation
    // (`assertSignUpAllowed`). Node throws the refusal, so it is in `error`.
    if settings.is_sso_required {
        let refusal = AuthError::BadData(SSO_REQUIRED_SIGN_UP_MESSAGE.to_string());
        return Ok(refusal.into_thrown_response());
    }
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let setup_token = first_admin::read_setup_token(&body["miscDataProps"]);
    let registration_token = field_str(&body["miscDataProps"], "registrationToken")
        .map(str::trim)
        .filter(|tok| is_hyphenated_uuid(tok));
    let invitation_project_id = field_str(
        &body["miscDataProps"],
        invitation_sso_sign_in::SIGN_UP_INVITATION_PROJECT_KEY,
    )
    .map(str::trim)
    .filter(|id| is_hyphenated_uuid(id));
    let is_first =
        !state.config.is_billing_enabled && state.store.is_awaiting_first_account().await?;
    let expected_token = settings.first_account_setup_token.as_deref();
    let is_creating_first_admin = is_first
        && setup_token
            .zip(expected_token)
            .is_some_and(|(given, expected)| first_admin::setup_token_matches(expected, given));
    if settings.disable_signup && !is_creating_first_admin && registration_token.is_none() {
        let data = payload_data(&body);
        if let Some(raw_email) = request_fields::email(data, "email")
            .ok()
            .filter(|e| is_valid_email(e))
            .map(str::to_ascii_lowercase)
        {
            let bg_state = state.clone();
            let bg_client = client.clone();
            let after_answer = state.after_answer.clone();
            after_answer.run(async move {
                refuse_while_sign_up_is_off_notify(&bg_state, &bg_client, &raw_email).await;
            });
        }
        return Err(AuthError::BadData(SIGN_UP_TURNED_OFF_MESSAGE.to_string()));
    }
    let data = payload_data(&body);
    // The rule for a new password, before anything else is read from the
    // form. Node throws its refusal, so it is in `error`.
    if let Some(refusal) = supplied_password_error(&data["password"]) {
        return Ok(AuthError::BadData(refusal.to_string()).into_thrown_response());
    }
    let email = request_fields::email(data, "email")?;
    let password = request_fields::password(data, "password")?;
    let name =
        CredentialGuard::assert_present(typed_text(data, "name", TextType::Name), "Name", None)?;
    if !is_valid_email(email) {
        return Err(AuthError::BadData("Invalid email address.".to_string()));
    }
    // OneUptime Cloud makes no account at a disposable email service
    // (`DisposableEmailDomain`), and no server makes one at a domain its
    // master admin blocked (`email_domain_blocklist`), an invitation's
    // included: refused alike for every address at the domain, before the
    // account the address has is looked up or an invitation's token is
    // spent. Node throws the refusal, so it is in `error`.
    if let Some(refusal) = email_domain_blocklist::account_refusal(
        email,
        state.config.is_billing_enabled,
        settings.blocked_email_domains.as_deref(),
    ) {
        return Ok(AuthError::BadData(refusal.to_string()).into_thrown_response());
    }
    let attribution = SignUpAttribution::from_signup_data(data);
    let profile = extract_sign_up_profile(data);
    let account = NewAccount {
        email: email.to_ascii_lowercase(),
        name: name.to_string(),
        password: password.to_string(),
        is_first,
        attribution,
        profile,
        wants_release_news: body["miscDataProps"]["notifySelfHosted"] == true,
    };

    // An invitation's registration token proves ownership of the invited mailbox
    // and claims an unclaimed account directly (`Authentication.ts:1052`, #13904),
    // even while public sign-up is turned off.
    if let Some(token) = registration_token {
        let claimed = claim_invited_account(&state, &account, token, invitation_project_id);
        if let Some(saved) = claimed.await? {
            let device = extract_device_info(&headers, Some(&body));
            return sign_up_answer(&state, &saved, &headers, &meta, device).await;
        }
    }
    // A registration token that claimed nothing, while sign-up is turned off.
    if settings.disable_signup && !is_creating_first_admin {
        return Err(AuthError::BadData(SIGN_UP_TURNED_OFF_MESSAGE.to_string()));
    }

    let limits = &state.message_limits;
    // `EmailProvedSignUp.isProvedByEmail`: Cloud always proves addresses by
    // email; a self-hosted server does so once email can send publicly, except
    // for its very first account (which becomes its admin).
    let is_proved_by_email = if state.config.is_billing_enabled {
        true
    } else if is_first {
        false
    } else {
        state.store.can_send_email_publicly().await?
    };
    if is_proved_by_email {
        // Enterprise seat limit: a fact about the server, checked before the
        // answer alike for every address (`Authentication.ts:1096`).
        if let Err(refusal) = state
            .seat_limit_checker
            .assert_seat_available_for_new_user()
            .await
        {
            return Ok(refusal.into_thrown_response());
        }
        assert_fits_an_account(data, ColumnRefusal::BeforeAnswer)?;
        // Every sign-up here emails its address once, whichever email it is,
        // so it is counted before the answer, alike for every address.
        let permit = limits.assert_may_send(&client, MessageKind::SignUpEmail, email);
        let permit = permit.await?;
        let existing = state.store.find_user_by_email(&account.email).await?;
        let attempt_id = sign_up_attempt::new_attempt_id();
        let welcome_token = Uuid::new_v4().to_string();
        let key = &state.config.token_signing_key;
        let token = generate_sign_up_resend_token(key, email, &attempt_id, Utc::now());
        let is_our_page =
            !SameOriginRequest::is_foreign_page_request_to_host(&headers, Some(&state.rp.rp_id));
        let kept = is_our_page.then(|| sign_up_cookie(&token, meta.cookie_protocol));
        let mut answer = json!({
            "emailVerificationRequired": true,
            "verificationEmailResendToken": token,
            "verificationEmailResendAvailableInSeconds": VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS,
        });
        // The test-only seam: the address is acted on before the answer, so
        // the token is kept before the end-to-end stack follows it.
        let sign_up = SignUp {
            account,
            welcome_token,
            attempt_id,
            permit,
            origin: meta.origin,
        };
        if state.config.exposes_verification_code_for_e2e {
            let is_new = existing.is_none();
            let welcome_token = sign_up.welcome_token.clone();
            act_on_address(&state, sign_up, existing).await;
            if is_new {
                answer["emailVerificationToken"] = Value::String(welcome_token);
            }
        } else {
            let after_answer = state.after_answer.clone();
            after_answer.run(async move {
                act_on_address(&state, sign_up, existing).await;
            });
        }
        let answer = json!({ "_miscData": answer });
        return Ok(json_with_cookies(StatusCode::OK, answer, kept.as_slice()));
    }

    if let Some(existing) = state.store.find_user_by_email(email).await? {
        if !existing.password_hash.is_empty() {
            return Err(AuthError::BadData(format!(
                "An account with {} already exists. Sign in instead, or reset your password if you have forgotten it.",
                account.email
            )));
        }
        // Unclaimed invited account without an invitation link on a server
        // that does not prove addresses by email (`signUpWithoutProvingTheAddress`).
        if state
            .store
            .is_email_known_not_set_up()
            .await
            .unwrap_or(false)
        {
            return Err(AuthError::BadData(
                REGISTRATION_LINK_CANNOT_BE_EMAILED_MESSAGE.to_string(),
            ));
        }
        let _permit = limits
            .assert_may_send(&client, MessageKind::SignUpEmail, email)
            .await?;
        let mail = complete_registration_mail(&state, &existing).await?;
        state.mailer.send(mail).await;
        return Ok((
            StatusCode::OK,
            Json(json!({ "_miscData": { "registrationEmailSent": true } })),
        )
            .into_response());
    }
    // A new account's sign-up is counted first, so nothing is made for one
    // that is refused; one that makes nothing gives the address its count
    // back.
    let permit = limits.assert_may_send(&client, MessageKind::SignUpEmail, email);
    let permit = permit.await?;
    let made = async {
        // `createUserOnSignup`: the first account only with the setup token.
        if let Some(expected) = expected_token.filter(|_| account.is_first) {
            first_admin::assert_setup_token(expected, setup_token)?;
        }
        assert_fits_an_account(data, ColumnRefusal::AtCreate)?;
        state
            .seat_limit_checker
            .assert_seat_available_for_new_user()
            .await?;
        create_account(&state, &account, true).await
    };
    let user = given_back_unless_made(&state, permit, made.await).await?;
    if state.store.can_send_email_publicly().await.unwrap_or(false) {
        let server = state.config.server_address();
        state
            .mailer
            .send(AccountMail {
                kind: AccountMailKind::AccountReady {
                    is_master_admin: user.is_master_admin,
                },
                to: user.email.clone(),
                subject: format!("Welcome to {PRODUCT_NAME}. Your account is ready."),
                link: Some(format!("{server}/dashboard")),
            })
            .await;
    }
    let device = extract_device_info(&headers, Some(&body));
    sign_up_answer(&state, &user, &headers, &meta, device).await
}

/// Sets up the account that `account`'s address was invited to, with the registration `token`
/// of the invitation's link: the address is confirmed by it, and the invitation accepted.
/// `None` when that token is no longer the address's, or the account has a password already.
/// When a part of it fails the account has no password yet, and the link still works.
async fn claim_invited_account(
    state: &IdentityAppState,
    account: &NewAccount,
    token: &str,
    invitation_project_id: Option<&str>,
) -> Result<Option<UserRecord>, AuthError> {
    let (store, email) = (state.store.as_ref(), &account.email);
    let found = invitation_sso_sign_in::find_live_registration_token(store, token, email).await?;
    let Some(live) = found else {
        return Ok(None);
    };
    let existing = store.find_user_by_email(email).await?;
    let Some(read) = existing.filter(|user| user.password_hash.is_empty()) else {
        return Ok(None);
    };
    if read.is_blocked {
        return Err(AuthError::BadData(
            "This user is blocked. Please contact support.".to_string(),
        ));
    }
    second_step::assert_may_change_local_sign_in(store, &read).await?;
    let salt = PasswordHash::generate_salt();
    let secret = &state.config.encryption_secret;
    let claimed = UserRecord {
        name: account.name.clone(),
        password_hash: PasswordHash::hash(&account.password, &salt, secret)?,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified: true,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
        ..read.clone()
    };
    if account.profile.has_values() {
        store
            .update_user_signup_profile(&read.id, &account.profile)
            .await?;
    }
    let ends_more = ends_other_ways_in(store, &read).await?;
    let is_claimed = store
        .set_password_and_end_sessions(&read, &claimed, Some(&live.token))
        .await?;
    if !is_claimed {
        return Ok(None);
    }
    if ends_more {
        tell_of_other_ways_in(state, &claimed);
    }
    if let Some(project_id) = invitation_project_id {
        let accepted = store.accept_pending_project_invitations(project_id, &claimed.id);
        if let Err(error) = accepted.await {
            tracing::error!(
                user_id = %claimed.id,
                %project_id,
                %error,
                "Failed to accept project invitations for claimed account."
            );
        }
    }
    account.ask_for_release_news(state);
    Ok(Some(claimed))
}

/// What a sign-up made, when it made it; when it made nothing, nothing goes
/// to the address, so it gets its count back (`permit.giveBack`). The
/// client's count stays spent.
pub(super) async fn given_back_unless_made<T>(
    state: &IdentityAppState,
    permit: MessagePermit,
    made: Result<T, AuthError>,
) -> Result<T, AuthError> {
    if made.is_err() {
        state.message_limits.give_back(permit).await;
    }
    made
}

/// What a sign-up is refused with while sign-up is turned off
/// (`SIGN_UP_TURNED_OFF_MESSAGE`).
pub(super) const SIGN_UP_TURNED_OFF_MESSAGE: &str = "Sign up is turned off on this OneUptime server. If you were invited, use the link in your invitation email. Otherwise, ask your server's admin to turn it on.";

/// The account columns a sign-up's form may fill that hold text of a bounded
/// length, in the account table's order, with the name Node's refusal gives
/// each and its length (`SIGNUP_USER_COLUMNS`, `getMaxLengthFromTableColumnType`).
pub(super) const SIGN_UP_COLUMN_LENGTHS: [(&str, &str, usize); 19] = [
    ("name", "name", 50),
    ("email", "Email", 100),
    ("companyName", "companyName", 100),
    ("jobRole", "jobRole", 100),
    ("companySize", "companySize", 100),
    ("referral", "referral", 100),
    ("companyPhoneNumber", "Phone Number", 30),
    ("utmSource", "utmSource", 500),
    ("utmMedium", "utmMedium", 500),
    ("utmCampaign", "utmCampaign", 500),
    ("utmTerm", "utmTerm", 500),
    ("utmContent", "utmContent", 500),
    ("utmId", "utmId", 500),
    ("utmSourcePlatform", "utmSourcePlatform", 500),
    ("utmCreativeFormat", "utmCreativeFormat", 500),
    ("utmMarketingTactic", "utmMarketingTactic", 500),
    ("gadSource", "Google Ads Source", 500),
    ("gadCampaignId", "Google Ads Campaign ID", 500),
    ("utmUrl", "utmUrl", 500),
];

/// Whose words refuse a value longer than its column.
#[derive(Clone, Copy)]
pub(super) enum ColumnRefusal {
    /// `EmailProvedSignUp.assertFitsAnAccount`'s, before a sign-up's
    /// answer: the account is made only after it, alike for every address.
    BeforeAnswer,
    /// The create's own (`DatabaseService.checkMaxLengthOfFields`), on a
    /// server whose sign-up makes the account at once.
    AtCreate,
}

/// What creating the account would refuse the form for: a value longer
/// than its column. Lengths are counted as JavaScript counts them, in
/// UTF-16 units.
pub(super) fn assert_fits_an_account(
    data: &Value,
    refusal: ColumnRefusal,
) -> Result<(), AuthError> {
    for (column, title, max_length) in SIGN_UP_COLUMN_LENGTHS {
        let text = match &data[column] {
            Value::String(text) => text.clone(),
            Value::Number(number) => number.to_string(),
            typed => text_of(typed, "value").to_string(),
        };
        if text.encode_utf16().count() > max_length {
            return Err(AuthError::BadData(match refusal {
                ColumnRefusal::BeforeAnswer => format!(
                    "{title} can be at most {max_length} characters long. Shorten it and try again."
                ),
                ColumnRefusal::AtCreate => {
                    format!("{column} length cannot be more than {max_length} characters")
                }
            }));
        }
    }
    Ok(())
}

/// What a sign-up asks for: the account's address, name and password,
/// optional marketing attribution, optional company/profile fields,
/// whether it is the server's first account, which becomes its master admin,
/// and whether its person wants to hear of security patches and releases.
pub(super) struct NewAccount {
    pub(super) email: String,
    pub(super) name: String,
    pub(super) password: String,
    pub(super) is_first: bool,
    pub(super) attribution: Option<SignUpAttribution>,
    pub(super) profile: SignUpProfile,
    pub(super) wants_release_news: bool,
}

impl NewAccount {
    /// Tells the server that its person wants release news. For when the account is theirs: an
    /// address that had one before asks for nothing.
    fn ask_for_release_news(&self, state: &IdentityAppState) {
        if self.wants_release_news {
            state.notify_release_news_asked(ReleaseNewsSubscriber {
                email: self.email.clone(),
                name: self.name.clone(),
                company_name: self.profile.company_name.clone(),
                company_phone_number: self.profile.company_phone_number.clone(),
            });
        }
    }
}

pub(super) fn extract_sign_up_profile(data: &Value) -> SignUpProfile {
    let opt = |field: &str| {
        data.get(field)
            .and_then(|v| match v {
                Value::String(s) => Some(s.as_str()),
                Value::Object(obj) => obj.get("value").and_then(Value::as_str),
                _ => None,
            })
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
    };
    SignUpProfile {
        company_name: opt("companyName"),
        company_phone_number: opt("companyPhoneNumber"),
        job_role: opt("jobRole"),
        company_size: opt("companySize"),
        referral: opt("referral"),
    }
}

/// Best-effort completion email sent when sign-up is turned off and somebody
/// who is in a team, or invited to one, types their address into the sign-up
/// form before they have an account of their own (`refuseWhileSignUpIsOff`).
/// They may have joined already: a master admin can accept an invitation for
/// them, and a server can add people without one (#14611).
pub(super) async fn refuse_while_sign_up_is_off_notify(
    state: &IdentityAppState,
    client: &str,
    email: &str,
) {
    let Ok(Some(account)) = state.store.find_user_by_email(email).await else {
        return;
    };
    if !account.password_hash.is_empty() {
        return;
    }
    let Ok(true) = state.store.has_any_membership(&account.id).await else {
        return;
    };
    if state
        .store
        .is_email_known_not_set_up()
        .await
        .unwrap_or(false)
    {
        return;
    }
    if state
        .message_limits
        .assert_may_send(client, MessageKind::SignUpEmail, email)
        .await
        .is_err()
    {
        return;
    }
    if let Ok(mail) = complete_registration_mail(state, &account).await {
        state.mailer.send(mail).await;
    }
}

/// Saves `account` as a new account, its address verified or not, along with
/// any sanitized visitor attribution (#14045) and sign-up profile fields.
pub(super) async fn create_account(
    state: &IdentityAppState,
    account: &NewAccount,
    is_email_verified: bool,
) -> Result<UserRecord, AuthError> {
    let salt = PasswordHash::generate_salt();
    let hash = PasswordHash::hash(&account.password, &salt, &state.config.encryption_secret)?;
    let user = UserRecord {
        id: Uuid::new_v4().to_string(),
        email: account.email.clone(),
        name: account.name.clone(),
        timezone: None,
        clock_format: None,
        language: None,
        profile_pic_id: None,
        password_hash: hash,
        password_salt: Some(salt),
        is_password_generated: false,
        is_email_verified,
        is_blocked: false,
        is_master_admin: account.is_first,
        enable_two_factor_auth: false,
        reset_password_token: None,
        reset_password_expires_at: None,
        magic_link_token: None,
        magic_link_expires_at: None,
    };
    let attribution = account.attribution.as_ref();
    let store = &state.store;
    let saved = if account.is_first {
        let made = store.create_first_user(user, attribution).await?;
        made.ok_or_else(|| AuthError::BadData(FIRST_ACCOUNT_MADE_MESSAGE.to_string()))?
    } else {
        store
            .create_user_with_attribution(user, attribution)
            .await?
    };
    if account.profile.has_values() {
        state
            .store
            .update_user_signup_profile(&saved.id, &account.profile)
            .await?;
    }
    state.notify_user_created(CreatedUserEvent {
        user_id: saved.id.clone(),
        email: saved.email.clone(),
        name: saved.name.clone(),
        company_phone_number: account.profile.company_phone_number.clone(),
        company_name: account.profile.company_name.clone(),
        attribution: account.attribution.clone(),
    });
    account.ask_for_release_news(state);
    Ok(saved)
}

/// What a sign-up does with its address once every address has had the same
/// answer (`EmailProvedSignUp.actOnAddress`), `existing` being the account
/// the sign-up found for it:
///
/// - no account: one is made, its address unverified, and its welcome asks
///   it to verify the address with `welcome_token` - signing in waits for
///   that;
/// - an account that has signed up: nothing is made or changed, and its
///   owner is told someone tried to sign up with their address;
/// - an account nobody has signed up to yet (an invitation's): its link to
///   finish setting up.
///
/// Which it was is kept under `attempt_id` once its email is sent
/// ([`sign_up_attempt::record`]), for the resend token the answer carried.
/// Whoever signed up has had their answer, so a failure is logged.
pub(super) async fn act_on_address(
    state: &IdentityAppState,
    sign_up: SignUp,
    existing: Option<UserRecord>,
) {
    let acted = email_the_address(state, sign_up, existing).await;
    acted.unwrap_or_else(|error| tracing::error!(%error, "A sign-up was not acted on."));
}

/// What a sign-up that proves its address by email acts on after its
/// answer (`EmailProvedSignUp.actOnAddress`).
pub(super) struct SignUp {
    /// The account it asks for.
    account: NewAccount,
    /// The token of a new account's welcome email.
    welcome_token: String,
    /// What its resend token names it by (`SignUpAttempt`).
    attempt_id: String,
    /// Its count of emails to the address, given back when none goes.
    permit: MessagePermit,
    /// Where it came from: told to an account that has the address already.
    origin: RequestOrigin,
}

pub(super) async fn email_the_address(
    state: &IdentityAppState,
    sign_up: SignUp,
    existing: Option<UserRecord>,
) -> Result<(), AuthError> {
    let SignUp {
        account,
        welcome_token,
        attempt_id,
        permit,
        origin,
    } = sign_up;
    let (user_id, kind) = match existing {
        None => {
            let made = create_account(state, &account, false).await;
            let user = given_back_unless_made(state, permit, made).await?;
            let token =
                keep_email_link(state, &user, &welcome_token, VERIFY_EMAIL_LINK_EXPIRY_DAYS)
                    .await?;
            let server = state.config.server_address();
            let mail = AccountMail {
                kind: AccountMailKind::SignUpWelcome,
                to: user.email,
                subject: format!("Welcome to {PRODUCT_NAME}. Please verify your email."),
                link: Some(format!("{server}/accounts/verify-email/{token}")),
            };
            state.mailer.send(mail).await;
            (user.id, SignUpAttemptKind::NewAccount)
        }
        Some(user) if !user.password_hash.is_empty() => {
            send_account_already_exists(state, &user, &origin).await;
            (user.id, SignUpAttemptKind::ExistingAccount)
        }
        Some(user) => {
            let mail = complete_registration_mail(state, &user).await?;
            state.mailer.send(mail).await;
            (user.id, SignUpAttemptKind::UnclaimedAccount)
        }
    };
    sign_up_attempt::record(&*state.challenges, &attempt_id, &user_id, kind).await
}

fn account_already_exists_mail(state: &IdentityAppState, user: &UserRecord) -> AccountMail {
    let server = state.config.server_address();
    AccountMail {
        kind: AccountMailKind::AccountAlreadyExists,
        to: user.email.clone(),
        subject: format!("You already have a {PRODUCT_NAME} account"),
        link: Some(format!("{server}/accounts/login")),
    }
}

/// Tells an account that has signed up that somebody signed up with its
/// address (`AuthenticationEmail.sendAccountAlreadyExistsEmail`), when, from
/// where and on which device: its owner tells their own from a stranger's.
pub(super) async fn send_account_already_exists(
    state: &IdentityAppState,
    user: &UserRecord,
    origin: &RequestOrigin,
) {
    let mail = account_already_exists_mail(state, user);
    let asked_from = written_for(user, origin);
    state.mailer.send_asked_from(mail, asked_from).await;
}

/// Fallible delivery of the "already have an account" email for sign-up
/// resends, returning 503 so the resend fence is released on mail failure.
async fn try_send_account_already_exists(
    state: &IdentityAppState,
    user: &UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let mail = account_already_exists_mail(state, user);
    let asked_from = written_for(user, origin);
    if let Err(error) = state.mailer.try_send_asked_from(mail, asked_from).await {
        tracing::warn!(%error, user_id = %user.id, "Account already exists email could not be delivered.");
        return Err(verification_mail_unavailable());
    }
    Ok(())
}

async fn complete_registration_mail_with_token(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(String, AccountMail), AuthError> {
    let token = mint_email_link(state, user, REGISTRATION_LINK_EXPIRY_DAYS).await?;
    let server = state.config.server_address();
    let email = encode_uri_component(&user.email);
    let mail = AccountMail {
        kind: AccountMailKind::CompleteRegistration,
        to: user.email.clone(),
        subject: format!("Finish setting up your {PRODUCT_NAME} account"),
        link: Some(format!(
            "{server}/accounts/register?email={email}&token={token}"
        )),
    };
    Ok((token, mail))
}

/// An account nobody has signed up to yet, sent a new link to finish setting
/// up (`AuthenticationEmail.sendCompleteRegistrationEmail`).
pub(super) async fn complete_registration_mail(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<AccountMail, AuthError> {
    complete_registration_mail_with_token(state, user)
        .await
        .map(|(_, mail)| mail)
}

/// Fallible delivery of the "finish setting up your account" link for sign-up
/// resends: deletes the minted token and returns 503 if mail delivery fails.
async fn try_send_complete_registration(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    let (token, mail) = complete_registration_mail_with_token(state, user).await?;
    if let Err(error) = state.mailer.try_send(mail).await {
        tracing::warn!(%error, user_id = %user.id, "Complete registration email could not be delivered.");
        if let Err(cleanup) = state.store.delete_email_verification_token(&token).await {
            tracing::warn!(%cleanup, "Unsent registration link token could not be deleted.");
        }
        return Err(verification_mail_unavailable());
    }
    Ok(())
}

/// A new link emailed to `user`'s address, working for `days`
/// (`EmailVerificationToken`): its token.
pub(super) async fn mint_email_link(
    state: &IdentityAppState,
    user: &UserRecord,
    days: i64,
) -> Result<String, AuthError> {
    keep_email_link(state, user, &Uuid::new_v4().to_string(), days).await
}

/// `token`, kept as a link emailed to `user`'s address that works for `days`.
pub(super) async fn keep_email_link(
    state: &IdentityAppState,
    user: &UserRecord,
    token: &str,
    days: i64,
) -> Result<String, AuthError> {
    let record = EmailVerificationTokenRecord {
        token: token.to_string(),
        user_id: user.id.clone(),
        email: user.email.clone(),
        expires_at: Utc::now() + ChronoDuration::days(days),
        created_at: Utc::now(),
    };
    state.store.save_email_verification_token(record).await?;
    Ok(token.to_string())
}

/// Node's `/first-account`: whether the server awaits its first account
/// (`isWaitingForFirstAccount`), for the Accounts page to offer the first
/// admin's sign-up. Never on OneUptime's cloud; when it cannot tell, it
/// says no, and the usual sign-in page shows. The account itself is made
/// by `/signup`, with the server's setup token.
pub(super) async fn handle_first_account(State(state): State<Arc<IdentityAppState>>) -> Response {
    let is_awaiting = !state.config.is_billing_enabled
        && state
            .store
            .is_awaiting_first_account()
            .await
            .unwrap_or_else(|error| {
                tracing::warn!(%error, "Could not tell whether this server has an account yet; showing the usual sign-in page.");
                false
            });
    let answer = Json(json!({ "isAwaitingFirstAccount": is_awaiting }));
    ([(http::header::CACHE_CONTROL, "no-store")], answer).into_response()
}

/// `POST /sign-up-invitation` (`SignUpInvitationUtil.read`, #13904): read-only
/// lookup of what an invitation's sign-up page may display (`{ "invitation": ... | null }`),
/// gated by a live registration token for the invited address. Never spends the
/// token, never creates an account, and never sets a password.
pub(super) async fn handle_sign_up_invitation(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let data = payload_data(&body);
    let email = typed_text(data, "email", TextType::Email)
        .or_else(|| field_str(&body, "email"))
        .unwrap_or_default()
        .trim();
    let token = field_str(data, "token")
        .or_else(|| field_str(&body, "token"))
        .unwrap_or_default()
        .trim();
    let invitation = read_sign_up_invitation(&state, email, token)
        .await
        .unwrap_or_else(|err| {
            tracing::warn!(%err, "Could not read sign-up invitation details.");
            None
        });
    let answer = Json(json!({ "invitation": invitation })).into_response();
    never_cached(answer)
}

pub(super) async fn read_sign_up_invitation(
    state: &IdentityAppState,
    email: &str,
    token: &str,
) -> Result<Option<Value>, AuthError> {
    let Some(live) =
        invitation_sso_sign_in::find_live_registration_token(state.store.as_ref(), token, email)
            .await?
    else {
        return Ok(None);
    };
    let Some(user) = state.store.find_user_by_email(email).await? else {
        return Ok(None);
    };
    if user.id != live.user_id || !user.password_hash.is_empty() || user.is_blocked {
        return Ok(None);
    }
    let Some(details) = state
        .store
        .find_sign_up_invitation_details(&user.id)
        .await?
    else {
        return Ok(None);
    };
    let display_name = details.invitee_name.or_else(|| {
        let trimmed = user.name.trim();
        (!trimmed.is_empty()).then(|| trimmed.to_string())
    });
    let sso_sign_in = if user.is_master_admin {
        None
    } else {
        let pending = state.store.find_pending_invitations(&user.email).await?;
        if invitation_sso_sign_in::is_managed_by_projects_once_in(
            state.store.as_ref(),
            &user,
            &pending,
            &details.project_id,
        )
        .await
        .unwrap_or(false)
        {
            let rule = state
                .store
                .find_project_sign_in_rule(&details.project_id)
                .await
                .ok()
                .flatten();
            let providers =
                collect_project_sso_providers(state, &details.project_id, rule.as_ref())
                    .await
                    .unwrap_or_default();
            Some(json!({ "providers": providers }))
        } else {
            None
        }
    };
    Ok(Some(json!({
        "projectId": details.project_id,
        "projectName": details.project_name,
        "inviterName": details.inviter_name,
        "name": display_name,
        "isAccepted": details.is_accepted,
        "ssoSignIn": sso_sign_in,
    })))
}

/// `POST /sign-up-invitation/sso` (`SignUpInvitationUtil.confirmSsoSignIn`, #13904):
/// on OneUptime Cloud, takes the sign-up page's registration token as mailbox
/// confirmation for the provider of `projectId` the invitee picks
/// (`providerType`, `providerId`). Always answers `200 OK {}` with
/// `Cache-Control: no-store`.
pub(super) async fn handle_sign_up_invitation_sso(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let data = payload_data(&body);
    let email = typed_text(data, "email", TextType::Email)
        .or_else(|| field_str(&body, "email"))
        .unwrap_or_default();
    let token = field_str(data, "token")
        .or_else(|| field_str(&body, "token"))
        .unwrap_or_default();
    let project_id = field_str(data, "projectId")
        .or_else(|| field_str(&body, "projectId"))
        .unwrap_or_default();
    let picked = PickedProvider {
        provider_type: field_str(data, "providerType").unwrap_or_default(),
        id: field_str(data, "providerId").unwrap_or_default(),
    };
    let confirm = invitation_sso_sign_in::confirm_sign_up_invitation_sso;
    confirm(&state, email, token, project_id, picked).await;
    never_cached(empty_success())
}

/// `POST /invitation-sso-sign-in` (`Authentication.ts`): the project's SSO
/// page an invitation opened, as its person picks one of the project's
/// providers (`providerType`, `providerId`), with the invitation's
/// single-use link - its `token` and `signature` - and the `projectId`, at
/// the top of the body as the page sends them. On OneUptime's cloud the link
/// is taken as the mailbox's confirmation of that provider
/// ([`invitation_sso_sign_in::confirm`]). Every request is answered alike -
/// the same empty success, never cached - whatever came of it, so asking
/// tells nobody whether a link is live, which project it is for, or whether
/// its address has an account.
pub(super) async fn handle_invitation_sso_sign_in(
    State(state): State<Arc<IdentityAppState>>,
    Json(body): Json<Value>,
) -> Response {
    let text = |name: &str| field_str(&body, name).unwrap_or_default();
    let (token, signature) = (text("token"), text("signature"));
    let picked = PickedProvider {
        provider_type: text("providerType"),
        id: text("providerId"),
    };
    invitation_sso_sign_in::confirm(&state, token, signature, text("projectId"), picked).await;
    never_cached(empty_success())
}

/// Node's `/forgot-password`: an account with a password is emailed a link
/// to choose a new one, for a day; one with none yet, a link to set its
/// first, for a week. The link's token is kept only as its hash. An account
/// whose sign-in single sign-on manages - everyone but a master admin, while
/// the server requires it - is sent nothing, and every address gets the
/// same answer.
///
/// Only whether there is such an account is asked before the answer: what an
/// account costs on top - a token written, an email sent - comes after it,
/// so the time the answer takes tells one address from another no more than
/// its words do. A server that cannot send email says so, to every address.
pub(super) async fn handle_forgot_password(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let email = request_fields::email(data, "email")?;
    if let Some(refusal) =
        refusal_without_email(&state, PASSWORD_RESET_CANNOT_BE_EMAILED_MESSAGE).await
    {
        return Ok(refusal);
    }
    // Each request may email the address a link, so it is counted first -
    // before the token is replaced, so the link in the latest email still
    // works, and before the address is looked up, so a refusal says
    // nothing about an account.
    let limits = &state.message_limits;
    let kind = MessageKind::PasswordReset;
    limits.assert_may_send(&client, kind, email).await?;
    if let Some(user) = state.store.find_user_by_email(email).await? {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_password_link(&state, user, &meta.origin).await;
            sent.unwrap_or_else(|error| tracing::error!(%error, "A password link was not sent."));
        });
    }
    Ok(empty_success())
}

/// The refusal, in `message`, of a link this server cannot email: a fact
/// about the server, so every address is told it. Node throws it, so it is in
/// `error`. A server whose email settings cannot be read goes on, and the
/// email is what fails.
pub(super) async fn refusal_without_email(
    state: &IdentityAppState,
    message: &str,
) -> Option<Response> {
    let is_not_set_up = state.store.is_email_known_not_set_up().await;
    is_not_set_up
        .unwrap_or(false)
        .then(|| AuthError::BadData(message.to_string()).into_thrown_response())
}

/// Emails `user` the link to choose a password, asked for from `origin`:
/// nothing while single sign-on manages their sign-in, and nothing where the
/// password would open an account that nobody may open ([`opening_refusal`]).
pub(super) async fn email_password_link(
    state: &IdentityAppState,
    mut user: UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    if state.store.is_user_managed_by_sso(&user).await? {
        return Ok(());
    }
    let settings = state.store.get_global_settings().await?;
    let refusal = opening_refusal(state, &settings, &user.email, Some(&user)).await?;
    if refusal.is_some() {
        let domain = domain_of(&user.email).unwrap_or_default();
        tracing::info!(%domain, "No password link was sent: nobody has used the account yet, and nobody signs up at its email domain.");
        return Ok(());
    }
    let read = user.clone();
    let (lifetime, page, kind, subject) = if user.password_hash.is_empty() {
        let subject = format!("Set Your Password for {PRODUCT_NAME}");
        let lifetime = ChronoDuration::days(SET_PASSWORD_LINK_EXPIRY_DAYS);
        (
            lifetime,
            "set-password",
            AccountMailKind::SetPassword,
            subject,
        )
    } else {
        let subject = format!("Password Reset Request for {PRODUCT_NAME}");
        let lifetime = ChronoDuration::days(RESET_PASSWORD_LINK_EXPIRY_DAYS);
        (
            lifetime,
            "reset-password",
            AccountMailKind::ForgotPassword,
            subject,
        )
    };
    let token = Uuid::new_v4().to_string();
    user.reset_password_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.reset_password_expires_at = Some(Utc::now() + lifetime);
    state.store.update_user(&read, &user).await?;
    let link = format!("{}/accounts/{page}/{token}", state.config.server_address());
    let origin = written_for(&user, origin);
    let mail = AccountMail {
        kind,
        to: user.email,
        subject,
        link: Some(link),
    };
    state.mailer.send_asked_from(mail, origin).await;
    Ok(())
}

/// Node's `/reset-password`: the link's token, while it works, sets the
/// account's password once, verifies its address, ends its sessions, and
/// emails `"Password Changed."` whenever an existing password was replaced.
pub(super) async fn handle_reset_password(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let token = CredentialGuard::assert_present(
        field_str(data, "resetPasswordToken"),
        "Reset password token",
        Some(INCOMPLETE_RESET_LINK_MESSAGE),
    )?;
    let password = request_fields::password(data, "password")?;
    let hashed = hash_link_token(token, &state.config.encryption_secret);
    let mut user = state
        .store
        .find_user_by_reset_token(&hashed)
        .await?
        .ok_or_else(|| AuthError::BadData(RESET_LINK_INVALID_MESSAGE.to_string()))?;
    if !is_link_live(user.reset_password_expires_at) {
        return Err(AuthError::BadData(RESET_LINK_EXPIRED_MESSAGE.to_string()));
    }
    if user.is_blocked {
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    if state.store.is_user_managed_by_sso(&user).await? {
        return Err(AuthError::BadData(SSO_MANAGED_SIGN_IN_MESSAGE.to_string()));
    }
    if let Some(refusal) = password_validation_error(password) {
        return Err(AuthError::BadData(refusal.to_string()));
    }
    let read = user.clone();
    let had_password = !read.password_hash.is_empty();
    let salt = PasswordHash::generate_salt();
    user.password_hash = PasswordHash::hash(password, &salt, &state.config.encryption_secret)?;
    user.password_salt = Some(salt);
    user.is_password_generated = false;
    user.reset_password_token = None;
    user.reset_password_expires_at = None;
    user.magic_link_token = None;
    user.magic_link_expires_at = None;
    user.is_email_verified = true;
    let told = had_password.then(|| AccountSecurityMail {
        to: user.email.clone(),
        event: AccountSecurityEvent::PasswordChanged,
        origin: written_for(&user, &meta.origin),
        language: None,
    });
    let job = told.as_ref().and_then(|mail| state.mailer.job_of(mail));
    let ends_more = ends_other_ways_in(state.store.as_ref(), &read).await?;
    let consumed = state
        .store
        .set_password_and_tell(&read, &user, job.as_ref())
        .await?;
    if !consumed {
        return Err(AuthError::BadData(RESET_LINK_INVALID_MESSAGE.to_string()));
    }
    // Whoever held the old password entered the wrong codes after it.
    state.wrong_codes.forget(&user.id).await;
    // Match Node's `UserService.onUpdateSuccess`: tell the owner when an existing
    // password was changed, never when an account without one sets its first password.
    if let Some(mail) = told.filter(|_| job.is_none()) {
        state.mailer.send_security(mail).await;
    }
    if ends_more {
        tell_of_other_ways_in(&state, &user);
    }
    Ok(empty_success())
}

/// Node's `/send-magic-link`: an account a link could sign in now - one with
/// a password, not blocked, and not refused for lack of single sign-on - is
/// emailed one, which works once, for fifteen minutes, and replaces the
/// last. Its token is kept only as its hash, and every address gets the same
/// answer.
///
/// As at "Forgot password", a link is made and sent only after the answer.
pub(super) async fn handle_send_magic_link(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    if let Err(refusal) = verify_captcha(&state, &body, meta.client_ip.as_deref()).await {
        return Ok(refusal);
    }
    let data = payload_data(&body);
    let email = request_fields::email(data, "email")?;
    let settings = state.store.get_global_settings().await?;
    // No link goes while a master admin has them turned off, to any
    // address. Node throws the refusal, so it is in `error`.
    if settings.disable_magic_link_login {
        let refusal = AuthError::BadData(MAGIC_LINK_TURNED_OFF_MESSAGE.to_string());
        return Ok(refusal.into_thrown_response());
    }
    if let Some(refusal) =
        refusal_without_email(&state, SIGN_IN_LINK_CANNOT_BE_EMAILED_MESSAGE).await
    {
        return Ok(refusal);
    }
    let limits = &state.message_limits;
    limits
        .assert_may_send(&client, MessageKind::MagicLink, email)
        .await?;
    let found = state.store.find_user_by_email(email).await?;
    let may_sign_in = |user: &UserRecord| {
        let is_refused_without_sso = settings.is_sso_required && !user.is_master_admin;
        !(user.password_hash.is_empty() || user.is_blocked || is_refused_without_sso)
    };
    if let Some(user) = found.filter(may_sign_in) {
        let after_answer = state.after_answer.clone();
        after_answer.run(async move {
            let sent = email_sign_in_link(&state, user, &meta.origin).await;
            sent.unwrap_or_else(|error| tracing::error!(%error, "A sign-in link was not sent."));
        });
    }
    Ok(empty_success())
}

/// Emails `user` a link that signs them in, asked for from `origin`: it
/// replaces the last one.
pub(super) async fn email_sign_in_link(
    state: &IdentityAppState,
    mut user: UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    let token = Uuid::new_v4().to_string();
    let read = user.clone();
    user.magic_link_token = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.magic_link_expires_at =
        Some(Utc::now() + ChronoDuration::minutes(MAGIC_LINK_EXPIRY_MINUTES));
    state.store.update_user(&read, &user).await?;
    let link = format!(
        "{}/accounts/magic-link-login/{token}",
        state.config.server_address()
    );
    let origin = written_for(&user, origin);
    let mail = AccountMail {
        kind: AccountMailKind::MagicLink,
        to: user.email,
        subject: format!("Sign in to {PRODUCT_NAME}"),
        link: Some(link),
    };
    state.mailer.send_asked_from(mail, origin).await;
    Ok(())
}

/// What the browser that signs up keeps until the address is verified: `token`, which names the
/// sign-up, for as long as that works. It goes to the verification alone. Only our own page gets
/// it: another site's can have a browser sign up too, with a password that it chose.
fn sign_up_cookie(token: &str, protocol: HttpProtocol) -> BuiltCookie {
    BuiltCookie::new(cookie_names::USER_SIGN_UP, token, protocol)
        .http_only(true)
        .same_site(SameSite::Strict)
        .path(cookie_names::VERIFY_EMAIL_PATH)
        .max_age(VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS)
}

/// Whether the browser that sent `headers` is the one that signed `user` up, and so chose the
/// password ([`sign_up_cookie`]). A sign-up that found the account there already did not.
async fn is_from_where_it_was_signed_up(
    state: &IdentityAppState,
    headers: &HeaderMap,
    user: &UserRecord,
) -> Result<bool, AuthError> {
    let key = &state.config.token_signing_key;
    let cookies = request_cookies(headers);
    let kept = cookies.get(cookie_names::USER_SIGN_UP);
    let Some(sign_up) = kept.and_then(|token| verify_sign_up_resend_token(key, token, Utc::now()))
    else {
        return Ok(false);
    };
    let attempt = sign_up_attempt::read(&*state.challenges, &sign_up.attempt_id).await?;
    Ok(attempt.is_some_and(|attempt| {
        attempt.kind == SignUpAttemptKind::NewAccount
            && attempt.user_id.eq_ignore_ascii_case(&user.id)
    }))
}

/// Why `given` does not show that whoever sent it chose the password that `user` was signed up
/// with, or `None` when it is that password. Each try counts as one at the sign-in: who reads the
/// mailbox has no more guesses at it here.
async fn sign_up_password_refusal(
    state: &IdentityAppState,
    user: &UserRecord,
    given: &str,
    client_ip: Option<&str>,
) -> Result<Option<Response>, AuthError> {
    let client = ClientIp(client_ip.map(str::to_string));
    let refused = state.attempt_limits.refusal(
        IdentityRateLimitBucket::Login,
        &user.email,
        client.as_rate_limit_key(),
    );
    if let Some(refusal) = refused.await {
        return Ok(Some(refusal));
    }
    let proof = PasswordHash::verify_with_rotation(
        given,
        &user.password_hash,
        user.password_salt.as_deref(),
        &state.config.encryption_secret,
        state.config.previous_encryption_secret.as_deref(),
    )?;
    let wrong = || AuthError::BadData(SIGN_UP_PASSWORD_WRONG_MESSAGE.to_string());
    Ok((!proof.matched).then(|| wrong().into_response()))
}

/// Node's `/verify-email`: the link a new account's welcome carries
/// (`EmailVerificationToken`), while it works, verifies the address it was
/// sent to, for the account it was sent for.
///
/// The link alone turns on no password that may be somebody else's
/// ([`may_have_a_strangers_password`]): anyone can sign up with another person's address, and
/// that person is emailed a genuine link. It takes the browser that signed up, or the password
/// (`miscDataProps.password`). Anything else is answered `passwordRequired`, and the link goes on
/// working: a mail scanner that opens it confirms nothing. Who does not know the password goes on
/// without it (`miscDataProps.withoutPassword`), and it is gone (`passwordRemoved`).
///
/// Nor does the link alone move an account to a new address: whoever asked for that need not be
/// who reads the mailbox. It takes a browser signed in to the account (`signInRequired`).
pub(super) async fn handle_verify_email(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let token = CredentialGuard::assert_present(
        typed_text(data, "token", TextType::ObjectId)
            .or_else(|| field_str(data, "verificationToken")),
        "Verification token",
        Some(INCOMPLETE_VERIFICATION_LINK_MESSAGE),
    )?;
    let invalid = || AuthError::BadData(VERIFICATION_LINK_INVALID_MESSAGE.to_string());
    let link = state
        .store
        .find_email_verification_token(token)
        .await?
        .ok_or_else(invalid)?;
    if has_expired(link.expires_at, Utc::now()) {
        return Err(AuthError::BadData(
            VERIFICATION_LINK_EXPIRED_MESSAGE.to_string(),
        ));
    }
    // Check pending email-change confirmation first (`confirmEmailChange`, #14490).
    if let Some(pending_email) = state
        .store
        .find_user_pending_email_change(&link.user_id)
        .await?
    {
        if pending_email.eq_ignore_ascii_case(&link.email) {
            if let Some(holder) = state.store.find_user_by_email(&link.email).await? {
                if !holder.id.eq_ignore_ascii_case(&link.user_id) {
                    return Err(AuthError::BadData(
                        EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string(),
                    ));
                }
            }
            if !is_signed_in_to(&state, &headers, &link.user_id).await? {
                let waiting = json!({ "signInRequired": true, "email": link.email });
                let answer = Json(json!({ "_miscData": waiting }));
                return Ok((StatusCode::OK, answer).into_response());
            }
            let told = |change: &ConfirmedEmailChange| {
                let mail = mail_to_address_left(change, &meta.origin)?;
                state.mailer.job_of(&mail)
            };
            let Some(changed) = state
                .store
                .confirm_user_email_change_and_tell(&link.user_id, &link.email, &told)
                .await?
            else {
                return Err(invalid());
            };
            let _ = state
                .store
                .delete_email_verification_token(&link.token)
                .await;
            let answer = json!({
                "_miscData": {
                    "emailChanged": true,
                    "email": changed.user.email,
                }
            });
            if let Some(mail) = mail_to_address_left(&changed, &meta.origin) {
                send_unless_queued(&state, mail);
            }
            return Ok((StatusCode::OK, Json(answer)).into_response());
        }
    }
    let mut user = state
        .store
        .find_user_by_email(&link.email)
        .await?
        .ok_or_else(invalid)?;
    if !user.id.eq_ignore_ascii_case(&link.user_id) {
        return Err(AuthError::BadData(
            EMAIL_CHANGE_ADDRESS_TAKEN_MESSAGE.to_string(),
        ));
    }
    let was_verified = user.is_email_verified;
    let mut answer = json!({ "email": user.email });
    let mut spent = Vec::new();
    if may_have_a_strangers_password(state.store.as_ref(), &user).await? {
        let given = &body["miscDataProps"];
        if given["withoutPassword"] == true {
            let secret = &state.config.encryption_secret;
            confirm_address_in(state.store.as_ref(), secret, &mut user).await?;
            answer["passwordRemoved"] = json!(true);
        } else if is_from_where_it_was_signed_up(&state, &headers, &user).await? {
            let path = cookie_names::VERIFY_EMAIL_PATH;
            let name = cookie_names::USER_SIGN_UP;
            let removal = BuiltCookie::removal(name, path, meta.cookie_protocol, true);
            spent.push(removal.same_site(SameSite::Strict));
        } else if given["password"].is_null() {
            answer["passwordRequired"] = json!(true);
            let answer = Json(json!({ "_miscData": answer }));
            return Ok((StatusCode::OK, answer).into_response());
        } else {
            let password = request_fields::password(given, "password")?;
            let client_ip = meta.client_ip.as_deref();
            let refused = sign_up_password_refusal(&state, &user, password, client_ip);
            if let Some(refusal) = refused.await? {
                return Ok(refusal);
            }
        }
    }
    let read = user.clone();
    user.is_email_verified = true;
    state.store.update_user(&read, &user).await?;
    // The link keeps working until it expires: a mail scanner often opens it before its reader
    // does, who is then told that their address is verified. It can do nothing else.
    if !was_verified {
        state
            .mailer
            .send(AccountMail {
                kind: AccountMailKind::EmailVerified,
                to: user.email.clone(),
                subject: "Email Verified.".to_string(),
                link: None,
            })
            .await;
    }
    let answer = json!({ "_miscData": answer });
    Ok(json_with_cookies(StatusCode::OK, answer, &spent))
}

/// What tells the address an account left that it did
/// (`EmailAddressChangedNotice`): where to, masked, when and from where, and
/// whom to ask when it was not them. It is the one place an owner whose
/// session somebody else holds learns of it.
fn mail_to_address_left(
    change: &ConfirmedEmailChange,
    origin: &RequestOrigin,
) -> Option<AccountSecurityMail> {
    let ConfirmedEmailChange {
        previous_email,
        user,
    } = change;
    if previous_email.is_empty() || previous_email.eq_ignore_ascii_case(&user.email) {
        return None;
    }
    let event = AccountSecurityEvent::EmailAddressChanged {
        changed_by: EmailAddressChanger::AccountOwner,
        masked_address: mask_email_address(&user.email),
    };
    Some(security_mail(previous_email, user, event, origin))
}

/// Node's `/resend-verification-email`: another verification email for the
/// account a resend token or the link it was sent names - once a minute,
/// five times an hour, three times per credential - answered
/// `{emailSent, alreadyVerified, retryAfterSeconds}`. Never for an address
/// alone, which anyone could type to fill its owner's inbox. A fence in the
/// challenge store keeps two requests from both sending; it is read first,
/// so a request during a cooldown touches nothing else. A sign-up's resend
/// token is read first, and sends what the sign-up sent
/// ([`resend_sign_up_email`]). Node's route throws every refusal, so each is
/// answered in `error` (`expressErrorHandler`).
pub(super) async fn handle_resend_verification_email(
    State(state): State<Arc<IdentityAppState>>,
    MessageClient(client): MessageClient,
    meta: RequestMeta,
    body: Option<Json<Value>>,
) -> Response {
    let resent = resend_verification_email(&state, &client, &meta.origin, body).await;
    resent.unwrap_or_else(AuthError::into_thrown_response)
}

/// [`handle_resend_verification_email`]'s answer for `client`, or its
/// refusal.
pub(super) async fn resend_verification_email(
    state: &IdentityAppState,
    client: &str,
    origin: &RequestOrigin,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let now = Utc::now();
    let invalid = || AuthError::BadData(VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE.to_string());
    let data = body
        .as_ref()
        .and_then(|Json(body)| body.get("data"))
        .filter(|data| data.is_object())
        .ok_or_else(invalid)?;
    let supplied = |field: &str| data[field].as_str().filter(|value| !value.is_empty());
    let (user_id, email, issued_at) = match (supplied("resendToken"), supplied("verificationToken"))
    {
        (Some(token), None) => {
            let key = &state.config.token_signing_key;
            if let Some(claims) = verify_sign_up_resend_token(key, token, now) {
                return resend_sign_up_email(state, client, origin, claims, now).await;
            }
            let claims = verify_resend_token(key, token, now).ok_or_else(invalid)?;
            (claims.user_id, claims.email, claims.issued_at)
        }
        (None, Some(token)) => {
            let link = Uuid::parse_str(token).map_err(|_| invalid())?;
            let link = state
                .store
                .find_email_verification_token(&link.to_string())
                .await?
                .filter(|link| {
                    now - link.created_at
                        <= ChronoDuration::days(VERIFICATION_EMAIL_RESEND_MAX_LINK_AGE_DAYS)
                })
                .ok_or_else(invalid)?;
            (link.user_id, link.email, link.created_at)
        }
        _ => return Err(invalid()),
    };
    let user = state
        .store
        .find_user_by_id(&user_id)
        .await?
        .filter(|user| !user.password_hash.is_empty() && user.email.eq_ignore_ascii_case(&email))
        .ok_or_else(invalid)?;
    if user.is_blocked {
        return Err(AuthError::BadData(USER_BLOCKED_MESSAGE.to_string()));
    }
    let reply = resend_answer;
    if user.is_email_verified {
        return Ok(reply(false, true, 0));
    }
    // Cheap first: during a cooldown the fence is the only store touched.
    if let Some(retry_after_seconds) = resend_fence_wait(state, &user.id, now).await? {
        return Ok(reply(false, false, retry_after_seconds));
    }
    let window = ChronoDuration::seconds(VERIFICATION_EMAIL_RESEND_WINDOW_SECONDS);
    let since = issued_at.min(now - window);
    let limit = VERIFICATION_EMAIL_RESEND_HISTORY_LIMIT;
    let sent = state
        .store
        .email_verification_send_times(&user.id, since, limit)
        .await?;
    match evaluate(&sent, issued_at, now) {
        ResendDecision::CredentialExhausted => return Err(invalid()),
        ResendDecision::CoolingDown {
            retry_after_seconds,
        } => return Ok(reply(false, false, retry_after_seconds)),
        ResendDecision::Allowed => {}
    }
    let send = try_send_verification_email(state, &user);
    let sent = send_behind_resend_fence(state, &user.id, now, send).await?;
    if sent {
        tracing::info!(user_id = %user.id, "Verification email resent");
    }
    Ok(reply(
        sent,
        false,
        VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS,
    ))
}

/// A resend's answer: whether an email went, whether the address was
/// verified already, and how many seconds until another may be asked for.
pub(super) fn resend_answer(
    email_sent: bool,
    already_verified: bool,
    retry_after_seconds: i64,
) -> Response {
    let answer = resend_reply(email_sent, already_verified, retry_after_seconds);
    Json(answer).into_response()
}

/// Node's `resendSignUpEmail` (#9816): the email the sign-up `claims` name
/// sent, sent again, whichever it was - a new account's verification link
/// (or, verified since, it is told so), "you already have an account", or
/// an unclaimed account's link to finish setting up (claimed since, "you
/// already have an account") - and answered alike. Only to the address the
/// sign-up typed, while its account still has it. Held to the token's own
/// caps, read from the attempt rather than the account's emails, so they
/// are the same whoever owns the address, and counted for `client` with
/// the sign-up emails; the fence makes the send atomic, keyed by the
/// account as for any other resend.
pub(super) async fn resend_sign_up_email(
    state: &IdentityAppState,
    client: &str,
    origin: &RequestOrigin,
    claims: SignUpResendTokenClaims,
    now: DateTime<Utc>,
) -> Result<Response, AuthError> {
    let invalid = || AuthError::BadData(VERIFICATION_EMAIL_RESEND_INVALID_MESSAGE.to_string());
    let attempt = sign_up_attempt::read(&*state.challenges, &claims.attempt_id).await;
    // Nothing kept for it: a day gone by, or a cache that lost it.
    let attempt = attempt
        .map_err(resend_fence_unavailable)?
        .ok_or_else(invalid)?;
    let user = state
        .store
        .find_user_by_id(&attempt.user_id)
        .await?
        .filter(|user| user.email.eq_ignore_ascii_case(&claims.email))
        .ok_or_else(invalid)?;
    let reply = resend_answer;
    if attempt.kind == SignUpAttemptKind::NewAccount && user.is_email_verified {
        return Ok(reply(false, true, 0));
    }
    if let Some(retry_after_seconds) = resend_fence_wait(state, &user.id, now).await? {
        return Ok(reply(false, false, retry_after_seconds));
    }
    // The sign-up's own email, then each resend of it.
    let sent: Vec<DateTime<Utc>> = std::iter::once(claims.issued_at)
        .chain(attempt.resent_at.iter().copied())
        .collect();
    match evaluate(&sent, claims.issued_at, now) {
        ResendDecision::CredentialExhausted => return Err(invalid()),
        ResendDecision::CoolingDown {
            retry_after_seconds,
        } => return Ok(reply(false, false, retry_after_seconds)),
        ResendDecision::Allowed => {}
    }
    let limits = &state.message_limits;
    let kind = MessageKind::SignUpEmail;
    limits.assert_may_send(client, kind, &claims.email).await?;
    let cooldown = VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS;
    let send = send_sign_up_email_again(state, attempt.kind, &user, origin);
    if !send_behind_resend_fence(state, &user.id, now, send).await? {
        return Ok(reply(false, false, cooldown));
    }
    // Counted toward the token's caps. A cache that fails here has sent the
    // email already: the fence still holds the cooldown.
    let expires_at =
        claims.issued_at + ChronoDuration::seconds(VERIFICATION_EMAIL_RESEND_TOKEN_EXPIRY_SECONDS);
    let challenges = &*state.challenges;
    let attempt_id = &claims.attempt_id;
    let noted = sign_up_attempt::note_resend(challenges, attempt_id, &attempt, now, expires_at);
    if let Err(error) = noted.await {
        tracing::error!(%error, "A sign-up's resend was not counted.");
    }
    tracing::info!(user_id = %user.id, "Sign-up email resent");
    Ok(reply(true, false, cooldown))
}

/// What a sign-up of `kind` sent `user`, sent again: a new account its
/// verification link; an account that has a password "you already have an
/// account"; one that has none yet its link to finish setting up.
pub(super) async fn send_sign_up_email_again(
    state: &IdentityAppState,
    kind: SignUpAttemptKind,
    user: &UserRecord,
    origin: &RequestOrigin,
) -> Result<(), AuthError> {
    if kind == SignUpAttemptKind::NewAccount {
        return try_send_sign_up_verification_email(state, user).await;
    }
    if user.password_hash.is_empty() {
        try_send_complete_registration(state, user).await
    } else {
        try_send_account_already_exists(state, user, origin).await
    }
}

/// The cache key of the fence a resend for `user_id` claims.
pub(super) fn resend_fence_key(user_id: &str) -> String {
    format!("{VERIFICATION_EMAIL_RESEND_FENCE_NAMESPACE}-{user_id}")
}

/// What a resend answers while the fence cannot be reached
/// (`runVerificationEmailResendFenceOperation`): 503, in the limiter's words.
/// Without the fence, two requests could both send.
pub(super) fn resend_fence_unavailable(_: AuthError) -> AuthError {
    let (_, message) = IdentityRateLimitBucket::VerificationEmailResend.refusal_messages();
    AuthError::ServiceUnavailable(message.to_string())
}

/// How long a resend for `user_id` waits while another request's claim on
/// the fence stands ([`fence_retry_after_seconds`]), or `None` when no claim
/// can be read there.
pub(super) async fn resend_fence_wait(
    state: &IdentityAppState,
    user_id: &str,
    now: DateTime<Utc>,
) -> Result<Option<i64>, AuthError> {
    let fence = state.challenges.get(&resend_fence_key(user_id)).await;
    let fence = fence.map_err(resend_fence_unavailable)?;
    Ok(fence.and_then(|fence| fence_retry_after_seconds(&fence, now)))
}

/// Claims the fence for `user_id`, and then sends with `send`, which runs
/// only once the claim is this request's: whether it sent. While another
/// request holds the fence, nothing is sent. The claim
/// (`<claimed-at epoch ms>:<uuid>`, as Node writes it) is this request's
/// alone, so a send that fails takes back only its own claim, and nobody
/// waits for an email that never went. Taking it back is best effort: the
/// fence runs out on its own.
pub(super) async fn send_behind_resend_fence(
    state: &IdentityAppState,
    user_id: &str,
    now: DateTime<Utc>,
    send: impl std::future::Future<Output = Result<(), AuthError>>,
) -> Result<bool, AuthError> {
    let fence = resend_fence_key(user_id);
    let claim = format!("{}:{}", now.timestamp_millis(), Uuid::new_v4());
    let held = Duration::from_secs(VERIFICATION_EMAIL_RESEND_COOLDOWN_SECONDS.unsigned_abs());
    let claimed = state.challenges.set_nx(&fence, claim.clone(), held).await;
    if !claimed.map_err(resend_fence_unavailable)? {
        return Ok(false);
    }
    if let Err(error) = send.await {
        if let Err(release) = state.challenges.take_if_equals(&fence, &claim).await {
            tracing::error!(%release, "The verification email fence was not released.");
        }
        return Err(error);
    }
    Ok(true)
}
