//! Two-factor authentication (TOTP, backup codes), security keys, passkey sign-in/enrolment, and WebAuthn registration.

use super::*;
use crate::authenticator_codes::{use_authenticator_code, EnteredCode, USED_CODE_MESSAGE};
use crate::request_origin::read_session_sign_in;

pub(super) fn primary_method_of(data: &Value) -> SignInMethod {
    if read_magic_link_token(data).is_some() {
        SignInMethod::SignInLink
    } else {
        SignInMethod::Password
    }
}

pub(super) async fn handle_verify_totp_auth(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let _code_present = CredentialGuard::assert_present(field_str(data, "code"), "Code", None)?;
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    let kind = TwoFactorCodeKind::AuthenticatorCode;
    let in_a_row = match count_code(&state, &user, kind, data, &meta.origin).await {
        Ok(in_a_row) => in_a_row,
        Err(refusal) => return Ok(*refusal),
    };
    if let Err(refusal) = check_authenticator_code(&state, &user, data).await {
        // Refused - not a store that failed - it counts as a wrong code, whatever was wrong with it.
        if matches!(refusal, AuthError::BadData(_)) {
            record_wrong_authenticator_code(&state, &user, data, &meta.origin);
            tell_owner_of_wrong_codes(&state, &user, in_a_row, data, &meta.origin).await;
        }
        return Err(refusal);
    }
    if spend_link_carried(&state, &mut user, data).await? {
        confirm_after_own_second_step(&state, &mut user).await?;
    }
    finish_second_step(&state, &mut user).await;
    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::AuthenticatorApp);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

/// Records a sign-in that failed at the code of `user`'s authenticator app.
fn record_wrong_authenticator_code(
    state: &IdentityAppState,
    user: &UserRecord,
    data: &Value,
    origin: &RequestOrigin,
) {
    let reason = SignInFailureReason::WrongAuthenticatorCode;
    let sign_in = AttemptedSignIn::by(primary_method_of(data));
    state.record_failed_sign_in(&user.id, reason, sign_in, origin);
}

/// Uses `code` up as one of `app`'s: refused when the app does not show it
/// now, or when it was used before.
pub(super) async fn take_authenticator_code(
    state: &IdentityAppState,
    app: &TotpAuthenticatorRecord,
    code: &str,
) -> Result<(), AuthError> {
    let used = state.challenges.as_ref();
    let now = Utc::now().timestamp() as u64;
    let entered = use_authenticator_code(used, &app.id, &app.secret, code, now)
        .await
        .map_err(|_| {
            let (_, unavailable) = IdentityRateLimitBucket::TwoFactor.refusal_messages();
            AuthError::ServiceUnavailable(unavailable.to_string())
        })?;
    let refusal = match entered {
        EnteredCode::Right => return Ok(()),
        EnteredCode::Wrong if !app.is_verified => TWO_FACTOR_WRONG_NEW_APP_CODE_MESSAGE,
        EnteredCode::Wrong => TWO_FACTOR_WRONG_CODE_MESSAGE,
        EnteredCode::Used => USED_CODE_MESSAGE,
    };
    Err(AuthError::BadData(refusal.to_string()))
}

/// Whether `data`'s code is one the app it names (`twoFactorAuthId`) of
/// `user`'s shows now: it is used up by this.
async fn check_authenticator_code(
    state: &IdentityAppState,
    user: &UserRecord,
    data: &Value,
) -> Result<(), AuthError> {
    let code = field_str(data, "code").unwrap_or_default();
    let named = field_str(data, "twoFactorAuthId");
    let authenticator = state
        .store
        .list_totp_authenticators(&user.id)
        .await?
        .into_iter()
        .filter(|a| a.is_verified)
        .find(|a| named.is_none_or(|id| a.id.eq_ignore_ascii_case(id)))
        .ok_or_else(|| AuthError::BadData(TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE.to_string()))?;
    take_authenticator_code(state, &authenticator, code).await
}

pub(super) async fn handle_verify_totp_enrolment(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let named = CredentialGuard::assert_present(
        field_str(data, "twoFactorAuthId"),
        "Two factor auth id",
        None,
    )?;
    let code = CredentialGuard::assert_present(field_str(data, "code"), "Code", None)?;
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    let gone = || AuthError::BadData(TWO_FACTOR_AUTHENTICATOR_GONE_MESSAGE.to_string());
    let pending = state
        .store
        .list_totp_authenticators(&user.id)
        .await?
        .into_iter()
        .find(|a| !a.is_verified && a.id.eq_ignore_ascii_case(named))
        .ok_or_else(gone)?;
    if let Err(refusal) = take_authenticator_code(&state, &pending, code).await {
        if matches!(refusal, AuthError::BadData(_)) {
            record_wrong_authenticator_code(&state, &user, data, &meta.origin);
        }
        return Err(refusal);
    }
    // Spend any carried sign-in link BEFORE mutating TOTP enrolment or backup codes (#14490).
    let by_link = spend_link_carried(&state, &mut user, data).await?;
    // An admin may have removed the app while its code was checked: then it stays removed, and the
    // code finishes nothing.
    let confirmed = state
        .store
        .confirm_totp_authenticator(&user.id, &pending.id);
    if !confirmed.await? {
        return Err(gone());
    }
    // A link is all that they have proved: not that they made the account. Where nobody had proved
    // its address, what was there before goes, but for the app they have just set up.
    if by_link {
        confirm_address_with_app(&state, &mut user, &pending.id).await?;
    }
    state
        .store
        .delete_unverified_totp_authenticators(&user.id, 0)
        .await?;
    let display_codes = backup_codes_if_none(&state, &user, &meta.origin).await?;
    let read = user.clone();
    user.enable_two_factor_auth = true;
    state.store.update_user(&read, &user).await?;
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::AuthenticatorApp);
    sign_in_answer(
        &state,
        &user,
        &headers,
        &meta,
        device,
        sign_in,
        Some(display_codes),
    )
    .await
}

pub(super) async fn handle_verify_backup_code(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let code = CredentialGuard::assert_present(field_str(data, "backupCode"), "Backup code", None)?;
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    if !requires_two_factor(&state, &user).await? {
        return Err(AuthError::BadData(
            TWO_FACTOR_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let keys = state.store.list_webauthn_credentials(&user.id).await?;
    let authenticators = state.store.list_totp_authenticators(&user.id).await?;
    if keys.is_empty() && !authenticators.iter().any(|a| a.is_verified) {
        return Err(AuthError::BadData(
            "Two factor authentication is not set up for this account.".to_string(),
        ));
    }
    let kind = TwoFactorCodeKind::BackupCode;
    let in_a_row = match count_code(&state, &user, kind, data, &meta.origin).await {
        Ok(in_a_row) => in_a_row,
        Err(refusal) => return Ok(*refusal),
    };
    // Spend any carried sign-in link BEFORE burning a one-time backup code (#14490).
    let by_link = spend_link_carried(&state, &mut user, data).await?;
    let presented_hash = hash_backup_code(code, &user.id, &state.config.encryption_secret);
    // Its owner is told that it signed somebody in, from where, and how many are left.
    let used = |left: &usize| {
        let event = AccountSecurityEvent::BackupCodeUsed {
            remaining: *left,
            used_for: BackupCodeUse::SignIn,
        };
        security_mail(&user.email, &user, event, &meta.origin)
    };
    let told = |left: &usize| state.mailer.job_of(&used(left));
    let spent = state
        .store
        .spend_backup_code(&user.id, &presented_hash, &told)
        .await;
    let Ok(Some(spent)) = spent else {
        tell_owner_of_wrong_codes(&state, &user, in_a_row, data, &meta.origin).await;
        spent?;
        let reason = SignInFailureReason::WrongBackupCode;
        let sign_in = AttemptedSignIn::by(primary_method_of(data));
        state.record_failed_sign_in(&user.id, reason, sign_in, &meta.origin);
        return Err(AuthError::BadData(
            TWO_FACTOR_WRONG_BACKUP_CODE_MESSAGE.to_string(),
        ));
    };
    // The code is gone for good: nothing from here on may fail the sign-in
    // it bought but the session itself.
    if let Some(left) = spent.left {
        send_unless_queued(&state, used(&left));
    }
    if by_link {
        if let Err(error) = confirm_after_own_second_step(&state, &mut user).await {
            tracing::error!(%error, user_id = %user.id, "The address of an account that signed in with a link and a backup code could not be confirmed.");
        }
    }
    finish_second_step(&state, &mut user).await;
    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::BackupCode);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

pub(super) async fn handle_security_key_sign_in_options(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    if !requires_two_factor(&state, &user).await? {
        return Err(AuthError::BadData(
            TWO_FACTOR_NOT_ENABLED_MESSAGE.to_string(),
        ));
    }
    let creds = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, _challenge) = generate_security_key_authentication_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &creds,
    )
    .await?;
    Ok((StatusCode::OK, Json(json!({ "options": options }))).into_response())
}

pub(super) async fn handle_verify_webauthn_auth(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let assertion = AuthenticationAssertionPayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData("Invalid WebAuthn assertion payload.".to_string()))?;
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    let verified = async {
        let expected_challenge = state
            .challenges
            .take(&challenge_keys::security_key_login(&user.id))
            .await?
            .ok_or_else(|| AuthError::BadData("Security key challenge expired.".to_string()))?;
        let cred = state
            .store
            .find_webauthn_credential_by_cred_id(&assertion.id)
            .await?
            .filter(|c| c.user_id == user.id)
            .ok_or_else(|| {
                AuthError::BadData("Security key not registered for user.".to_string())
            })?;
        let new_cnt = verify_authentication_assertion(
            &state.rp,
            &expected_challenge,
            UserVerificationPolicy::Preferred,
            &cred,
            &assertion,
            false,
        )?;
        Ok::<_, AuthError>((cred, new_cnt))
    }
    .await;
    let (cred, new_cnt) = match verified {
        Ok(verified) => verified,
        Err(error) => {
            record_if_key_refused(&state, &user, &error, data, &meta.origin);
            return Err(error);
        }
    };
    // Spend any carried sign-in link BEFORE persisting the updated authenticator counter (#14490).
    let by_link = spend_link_carried(&state, &mut user, data).await?;
    if !state.store.set_webauthn_counter(&cred.id, new_cnt).await? {
        return Err(AuthError::BadData(
            "Security key not registered for user.".to_string(),
        ));
    }
    if by_link {
        confirm_after_own_second_step(&state, &mut user).await?;
    }
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::SecurityKey);
    sign_in_answer(&state, &user, &headers, &meta, device, sign_in, None).await
}

pub(super) async fn handle_security_key_enrolment_options(
    State(state): State<Arc<IdentityAppState>>,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    // The app asks for a passkey, for the phone's own browser. It says so beside `data`.
    let is_passkey = body.get("mobileHandOff") == Some(&Value::Bool(true));
    if is_passkey && !state.config.protocol.is_https() {
        return Err(AuthError::BadData(
            second_step::PASSKEY_NEEDS_HTTPS_MESSAGE.to_string(),
        ));
    }
    let existing = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, _chal) = generate_registration_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &user.email,
        &user.name,
        is_passkey,
        &existing,
    )
    .await?;

    if is_passkey {
        let hand_off_id =
            MobilePasskeyEnrolment::store_options(state.challenges.as_ref(), &options).await?;
        return Ok(never_cached(
            Json(json!({ "handOffId": hand_off_id })).into_response(),
        ));
    }
    Ok((StatusCode::OK, Json(json!({ "options": options }))).into_response())
}

pub(super) async fn handle_mobile_passkey_enrolment_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> Result<Response, ThrownRefusal> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let data = payload_data(&body);
    let hand_off_id = field_str(data, "handOffId").unwrap_or_default();
    let options =
        MobilePasskeyEnrolment::take_options(state.challenges.as_ref(), hand_off_id).await?;
    Ok(never_cached(
        Json(json!({ "options": options })).into_response(),
    ))
}

pub(super) async fn handle_verify_security_key_enrolment(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    MessageClient(client): MessageClient,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let data = payload_data(&body);
    let payload = RegistrationResponsePayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData("Invalid registration credential.".to_string()))?;
    let mut user = verify_primary_credentials(&state, data, &client, &meta.origin).await?;
    assert_may_enrol_second_step(&state, &user, data, &meta.origin).await?;
    let registered = async {
        let verified =
            verify_registration_response(state.challenges.as_ref(), &state.rp, &user.id, &payload)
                .await?;
        Ok::<_, AuthError>((payload, verified))
    }
    .await;
    let (payload, (cred_id, cose_bytes, counter, is_passkey)) = match registered {
        Ok(registered) => registered,
        Err(error) => {
            record_if_key_refused(&state, &user, &error, data, &meta.origin);
            return Err(error);
        }
    };

    // Spend any carried sign-in link BEFORE persisting the credential or minting backup codes (#14490).
    if spend_link_carried(&state, &mut user, data).await? {
        // Before the key is saved: what was there before goes where nobody had proved the address.
        confirm_proved_address(&state, &mut user).await?;
    }
    state
        .store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user.id.clone(),
            credential_id: URL_SAFE_NO_PAD.encode(cred_id),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose_bytes),
            counter,
            is_passkey: Some(is_passkey),
            // Nobody types a name while signing in: the profile lists it by
            // Node's, which its person can change there.
            name: if is_passkey {
                second_step::SIGN_IN_PASSKEY_NAME.to_string()
            } else {
                second_step::SIGN_IN_SECURITY_KEY_NAME.to_string()
            },
            transports: payload.transports,
        })
        .await?;
    // An app the first step offered and nobody finished is dead weight now,
    // holding a secret nobody uses.
    state
        .store
        .delete_unverified_totp_authenticators(&user.id, 0)
        .await?;

    let display = backup_codes_if_none(&state, &user, &meta.origin).await?;
    let read = user.clone();
    user.enable_two_factor_auth = true;
    state.store.update_user(&read, &user).await?;
    finish_second_step(&state, &mut user).await;

    let device = extract_device_info(&headers, Some(&body));
    let sign_in =
        SessionSignIn::with_second_factor(primary_method_of(data), SecondFactor::SecurityKey);
    sign_in_answer(
        &state,
        &user,
        &headers,
        &meta,
        device,
        sign_in,
        Some(display),
    )
    .await
}

pub(super) async fn handle_passkey_login_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    body: Option<Json<Value>>,
) -> Result<Response, ThrownRefusal> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let mobile_ctx = match body.as_ref().and_then(|Json(b)| b.get("mobileAuth")) {
        Some(asked) => {
            let req: MobilePasskeyRequest =
                serde_json::from_value(asked.clone()).map_err(|_| {
                    AuthError::BadData(crate::passkeys::MOBILE_PASSKEY_HANDOFF_ERROR.to_string())
                })?;
            Some(MobilePasskeyLogin::validate_request(&req, &state.rp)?)
        }
        None => None,
    };

    let (options, challenge_id) =
        generate_passkey_authentication_options(state.challenges.as_ref(), &state.rp).await?;
    if let Some(ctx) = &mobile_ctx {
        MobilePasskeyLogin::store_challenge_context(state.challenges.as_ref(), &challenge_id, ctx)
            .await?;
    }
    let cookie =
        build_passkey_login_cookie(&challenge_id, mobile_ctx.is_some(), meta.cookie_protocol);
    Ok(json_with_cookies(
        StatusCode::OK,
        json!({ "options": options }),
        &[cookie],
    ))
}

pub(super) async fn handle_passkey_login(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, ThrownRefusal> {
    assert_passkey_origin(
        headers
            .get(http::header::ORIGIN)
            .and_then(|v| v.to_str().ok()),
        &state.rp.origin,
    )?;
    let answer = sign_in_with_passkey(&state, &headers, &meta, &body).await;
    // The cookie is good for one sign-in, whatever became of it.
    let spent = BuiltCookie::removal(cookie_names::PASSKEY_LOGIN, "/", meta.cookie_protocol, true);
    Ok(attach_cookies(
        answer.unwrap_or_else(AuthError::into_thrown_response),
        &[spent],
    ))
}

async fn sign_in_with_passkey(
    state: &Arc<IdentityAppState>,
    headers: &HeaderMap,
    meta: &RequestMeta,
    body: &Value,
) -> Result<Response, AuthError> {
    let cookies = request_cookies(headers);
    let (challenge_id, is_mobile) = cookies
        .get(cookie_names::PASSKEY_LOGIN)
        .map(|cookie| read_passkey_login_cookie(cookie))
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    let expected_challenge = state
        .challenges
        .take(&challenge_keys::passkey_login(challenge_id))
        .await?
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;

    let data = payload_data(body);
    let assertion = AuthenticationAssertionPayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;

    // Whatever it was registered as: a key signs in on its own once its device has checked the
    // person, which the assertion says.
    let cred = state
        .store
        .find_webauthn_credential_by_cred_id(&assertion.id)
        .await?
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    let new_cnt = verify_authentication_assertion(
        &state.rp,
        &expected_challenge,
        UserVerificationPolicy::Required,
        &cred,
        &assertion,
        true,
    )
    // What did not hold is not told: the asker has proved nothing yet.
    .map_err(|_| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    if !state.store.set_webauthn_counter(&cred.id, new_cnt).await? {
        return Err(AuthError::BadData(
            crate::passkeys::PASSKEY_LOGIN_ERROR.to_string(),
        ));
    }

    let user = state
        .store
        .find_user_by_id(&cred.user_id)
        .await?
        .filter(|u| u.is_email_verified && !u.is_blocked)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    // Before a mobile sign-in is handed its code.
    assert_non_sso_sign_in_allowed(state, &user).await?;

    let mobile_ctx = MobilePasskeyLogin::consume_challenge_context(
        state.challenges.as_ref(),
        challenge_id,
        &state.rp,
    )
    .await?;
    // What the app started never signs the phone's browser in instead, nor the other way round.
    if mobile_ctx.is_some() != is_mobile {
        return Err(AuthError::BadData(
            crate::passkeys::PASSKEY_LOGIN_ERROR.to_string(),
        ));
    }
    if let Some(mobile_ctx) = mobile_ctx {
        let (_, callback_url) = MobilePasskeyLogin::create_authorization_code(
            state.challenges.as_ref(),
            (&user.id, &cred.id),
            &mobile_ctx,
            &state.rp,
        )
        .await?;
        let answer = json!({ "mobileAuth": { "callbackUrl": callback_url } });
        return Ok((StatusCode::OK, Json(answer)).into_response());
    }
    refresh_all_permissions(state, &user).await?;
    let device = extract_device_info(headers, Some(body));
    let (session, access_token, cookies) = issue_user_session(
        state,
        &user,
        true,
        headers,
        meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Passkey)),
    )
    .await?;
    let answer = passkey_answer(&user, &session, &access_token);
    Ok(json_with_cookies(StatusCode::OK, answer, &cookies))
}

/// `SsoRequiredSignIn.assertNonSsoSignInAllowed`: while the server requires
/// single sign-on, only a master admin signs in without it - whose sign-in
/// does not read the rule at all. Asked once the account is proved, so only
/// its holder is told why.
pub(super) async fn assert_non_sso_sign_in_allowed(
    state: &IdentityAppState,
    user: &UserRecord,
) -> Result<(), AuthError> {
    if user.is_master_admin || !state.store.get_global_settings().await?.is_sso_required {
        return Ok(());
    }
    Err(AuthError::BadData(SSO_REQUIRED_SIGN_IN_MESSAGE.to_string()))
}

pub(super) async fn handle_mobile_passkey_exchange(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, ThrownRefusal> {
    // The app sends no origin. A browser does, and has to be on OneUptime's own page.
    if let Some(origin) = headers.get(http::header::ORIGIN) {
        assert_passkey_origin(origin.to_str().ok(), &state.rp.origin)?;
    }
    let req: MobilePasskeyExchangeRequest = serde_json::from_value(body.clone()).map_err(|_| {
        AuthError::BadData(crate::passkeys::MOBILE_PASSKEY_HANDOFF_ERROR.to_string())
    })?;
    let (user_id, passkey_id) =
        MobilePasskeyLogin::exchange_authorization_code(state.challenges.as_ref(), &req, &state.rp)
            .await?;
    let user = state
        .store
        .find_user_by_id(&user_id)
        .await?
        .filter(|u| u.is_email_verified && !u.is_blocked)
        .ok_or_else(|| AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()))?;
    // The passkey may have been removed since, and a code for it signs nobody in then.
    let keys = state.store.list_webauthn_credentials(&user.id).await?;
    if !keys.iter().any(|key| key.id == passkey_id) {
        return Err(AuthError::BadData(crate::passkeys::PASSKEY_LOGIN_ERROR.to_string()).into());
    }
    // Or the server may have come to require SSO since.
    assert_non_sso_sign_in_allowed(&state, &user).await?;
    refresh_all_permissions(&state, &user).await?;
    // The app keeps the tokens: no cookies are set (`setCookie: false`).
    let device = extract_device_info(&headers, Some(&body));
    let (session, access_token, _) = issue_user_session(
        &state,
        &user,
        true,
        &headers,
        &meta,
        device,
        Some(SessionSignIn::simple(SignInMethod::Passkey)),
    )
    .await?;
    let answer = passkey_answer(&user, &session, &access_token);
    Ok((StatusCode::OK, Json(answer)).into_response())
}

// ============================================================================
// 7. Authenticated User WebAuthn Registration (`/api/user-webauthn/*`)
// ============================================================================

/// Verifies that `session` has confirmed identity within
/// `REAUTHENTICATION_WINDOW_IN_MINUTES`: either via the shared Valkey/cache
/// confirmation key (`reauthentication:confirmed:<sessionId>`, #13891) OR, for
/// an account without a user-chosen password and without a verified passkey
/// (`methods.signInAgain`), via a fresh `SignInAgain` recorded on the session
/// (`signInAgain.reauthenticatedAt`) or a fresh `SignInLink` sign-in
/// (`session.created_at`). Fails closed with `503 ServiceUnavailable` when the
/// confirmation store cannot be reached for an account that confirms in place.
pub(super) async fn assert_session_reauthenticated(
    state: &IdentityAppState,
    user: &UserRecord,
    session: &UserSessionRecord,
) -> Result<(), AuthError> {
    second_step::assert_may_change_local_sign_in(state.store.as_ref(), user).await?;
    let now_ms = Utc::now().timestamp_millis();
    let cache_unknown = match is_reauthentication_confirmed(
        state.challenges.as_ref(),
        &session.id,
        &user.id,
        now_ms,
    )
    .await
    {
        Ok(true) => return Ok(()),
        Ok(false) => false,
        Err(_) => true,
    };

    let has_password = !user.password_hash.is_empty() && !user.is_password_generated;
    let has_passkey = if has_password {
        false
    } else {
        state
            .store
            .list_webauthn_credentials(&user.id)
            .await?
            .iter()
            .any(StoredWebAuthnCredential::may_be_passkey)
    };
    let sign_in_again = !has_password && !has_passkey;

    if sign_in_again {
        let sign_in = read_session_sign_in(session.additional_info.as_ref());
        let confirmed_at = match sign_in.as_ref() {
            Some(sign_in) => match &sign_in.sign_in_again {
                Some(SessionSignInAgain::Confirmed { reauthenticated_at }) => {
                    Some(*reauthenticated_at)
                }
                Some(SessionSignInAgain::Refused { .. }) => None,
                None if sign_in.method == SignInMethod::SignInLink => Some(session.created_at),
                None => None,
            },
            None => session.reauthenticated_at,
        };
        let window_ms = REAUTHENTICATION_WINDOW_IN_MINUTES * 60 * 1000;
        if confirmed_at.is_some_and(|at| at.timestamp_millis().saturating_add(window_ms) > now_ms) {
            return Ok(());
        }
    }

    if cache_unknown && !sign_in_again {
        return Err(AuthError::ServiceUnavailable(
            "We could not confirm it's you right now. Try again in a minute.".to_string(),
        ));
    }

    let mut details = serde_json::Map::new();
    details.insert(
        "refusalCode".to_string(),
        Value::String("reauthentication_required".to_string()),
    );
    details.insert(
        "reauthenticationPurpose".to_string(),
        Value::String("OwnSignIn".to_string()),
    );
    Err(AuthError::Refused {
        message: "Confirm it's you before you change how you sign in, then try again.".to_string(),
        details,
    })
}

pub(super) async fn handle_webauthn_gen_reg_options(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, AuthError> {
    let (user, session) = authenticate_session(&state, &headers).await?;
    assert_session_reauthenticated(&state, &user, &session).await?;
    let is_passkey = body
        .as_ref()
        .and_then(|Json(v)| v.get("isPasskey").and_then(Value::as_bool))
        .unwrap_or(false);
    let existing = state.store.list_webauthn_credentials(&user.id).await?;
    let (options, challenge) = generate_registration_options(
        state.challenges.as_ref(),
        &state.rp,
        &user.id,
        &user.email,
        &user.name,
        is_passkey,
        &existing,
    )
    .await?;
    Ok((
        StatusCode::OK,
        Json(json!({ "options": options, "challenge": challenge })),
    )
        .into_response())
}

pub(super) async fn handle_webauthn_verify_reg(
    State(state): State<Arc<IdentityAppState>>,
    headers: HeaderMap,
    meta: RequestMeta,
    Json(body): Json<Value>,
) -> Result<Response, AuthError> {
    let (user, session) = authenticate_session(&state, &headers).await?;
    assert_session_reauthenticated(&state, &user, &session).await?;
    let data = payload_data(&body);
    let payload = RegistrationResponsePayload::from_browser_json(&data["credential"])
        .ok_or_else(|| AuthError::BadData("Invalid registration payload.".to_string()))?;
    let (cred_id, cose_bytes, counter, is_passkey) =
        verify_registration_response(state.challenges.as_ref(), &state.rp, &user.id, &payload)
            .await?;

    state
        .store
        .save_webauthn_credential(StoredWebAuthnCredential {
            id: Uuid::new_v4().to_string(),
            user_id: user.id.clone(),
            credential_id: URL_SAFE_NO_PAD.encode(cred_id),
            public_key_cose_b64: URL_SAFE_NO_PAD.encode(cose_bytes),
            counter,
            is_passkey: Some(is_passkey),
            name: field_str(data, "name")
                .unwrap_or("Security Key")
                .to_string(),
            transports: payload.transports,
        })
        .await?;

    let backup_codes = match backup_codes_if_none(&state, &user, &meta.origin).await {
        Ok(codes) => codes,
        Err(error) => {
            tracing::error!(
                user_id = %user.id,
                %error,
                "Failed to generate backup codes after saving WebAuthn credential."
            );
            Vec::new()
        }
    };

    Ok((StatusCode::OK, Json(json!({ "backupCodes": backup_codes }))).into_response())
}
