//! Wave 1 (`#13739`) — `UserAPI` (self & admin), 2FA (`UserTotpAuth`, `UserTwoFactorBackupCode`,
//! `UserWebAuthn`), `UserNotificationSetting`, `UserNotificationMethodAdmin`,
//! `CustomNotificationChannel`, `ApiKeyAPI`, `ChannelVerification` engine (Email/SMS/Call/WhatsApp/
//! IncomingCallNumber), `UserTelegramAPI`, workspace/webhook test APIs, and `UserPushAPI`.

use crate::files_settings::build_file_response;
use crate::projects::remove_user_memberships_in_project;
use crate::reauthentication::{
    self, session_of, two_factor_account, two_factor_is_required_of, Proof, ReauthenticationPurpose,
};
use crate::state::{
    CoreDomainState, CustomNotificationChannelRecord, NotificationChannelRecord, PushDeviceRecord,
    UserRecord, UserWebAuthnCredential, VerificationChannelKind,
};
use crate::{
    assert_authenticated_project_member, assert_authenticated_user, assert_credential_can_write,
    assert_credentials_present, assert_master_admin, assert_master_admin_or_master_api_key,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, client_ip,
    generate_random_secret_uuid, no_cache_json, no_store_json, parse_json_object, parse_uuid,
    secret_hint, ClientPeer, DomainError,
};
use axum::body::Bytes;
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use chrono::{DateTime, SecondsFormat, Utc};
use ou_auth::account_links::{hash_link_token, RESET_PASSWORD_LINK_EXPIRY_DAYS};
use ou_auth::account_mail::{AccountMail, AccountMailError, AccountMailKind, PRODUCT_NAME};
use ou_auth::crypto_tokens::{
    generate_backup_codes, verify_totp_code, TwoFactorRequirementAccount,
};
use ou_auth::HttpProtocol;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_crypto::{
    decrypt_with_rotation, encrypt as encrypt_secret_value, generate_password_salt, hash_password,
    timing_safe_equal, verify_hs256_jwt, ENCRYPTED_VALUE_PREFIX,
};
use ou_db_pg::{InteractionProps, PgService, PgServiceConfig, Slug, SqlxPgExecutor, UserType};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_notifications::custom_channel::{
    build_custom_channel_test_payload, record_custom_channel_health, send_custom_channel,
    webhook_ssrf_policy_from_process_env, CustomChannelConfig, CustomChannelPerson,
    CustomChannelReference, CustomChannelTestInput, MqttChannelConfig,
    DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS, DEFAULT_MQTT_TOPIC_TEMPLATE,
};
use ou_notifications::email_senders::{send_account_security_email, AccountSecurityEmail};
use ou_notifications::email_service::{MailService, ProviderMailTransports};
use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
use ou_notifications::email_store::PgEmailStore;
use ou_notifications::email_templates::EmailRenderSettings;
use ou_notifications::messaging_push::PushDeliveryLevel;
use ou_notifications::push_support::{
    build_expo_push_client, deactivate_gone_push_device, hash_push_device_token,
    is_valid_critical_alert_sound, load_or_create_vapid_keys_with_pool, send_push_to_device,
    DevicePushMessage, DEFAULT_VAPID_SUBJECT,
};
use ou_notifications::smtp_egress::EgressPolicy;
use ou_notifications::telephony_config::{
    build_channel_verification_call, build_channel_verification_email,
    build_channel_verification_sms, build_telegram_verification_info,
    load_server_telephony_config_with_pool,
};
use ou_notifications::whatsapp_templates::build_whatsapp_verification_code;
use ou_tz::Tz;
use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
use rand::Rng;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::str::FromStr;
use std::sync::Arc;
use uuid::Uuid;

// ============================================================================
// Exact Channel Verification Messages (ChannelVerificationMessages.ts)
// ============================================================================

/// Generic message masking missing, non-owner, and former-project-member channel rows identically.
pub const CHANNEL_NOT_FOUND_MESSAGE: &str =
    "This notification method is not in your list any more. Add it again, then verify it.";
/// Message when a channel is already verified.
pub const CHANNEL_ALREADY_VERIFIED_MESSAGE: &str =
    "This notification method is already verified. You can close this dialog.";
/// Message when an incorrect 6-digit code is submitted under the attempt limit.
pub const CHANNEL_INCORRECT_CODE_MESSAGE: &str =
    "That code is not right. Enter the code from the latest message we sent, or send a new code.";
/// Message when a verification code has expired (or has no expiry timestamp).
pub const CHANNEL_EXPIRED_MESSAGE: &str =
    "This verification code has expired. Please request a new code.";
/// Message when the 5-attempt limit is reached and the stored challenge is burned.
pub const CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE: &str =
    "Too many incorrect attempts. This verification code is no longer valid. Please request a new code.";
/// Message when `itemId` is omitted on verify/resend/status.
pub const CHANNEL_NO_ITEM_MESSAGE: &str =
    "The request did not say which notification method to verify. Reload the page and try again.";
/// Message when `code` is omitted on verify.
pub const CHANNEL_NO_CODE_MESSAGE: &str = "Enter the code from the message we sent.";

/// What a person whose sign-in single sign-on manages is told when they
/// change it (Node's `SSO_MANAGED_SIGN_IN_MESSAGE`).
pub const SSO_MANAGED_SIGN_IN_MESSAGE: &str = "Your organization signs you in with single sign-on (SSO), so your password, passkeys and two-factor authentication are managed by your identity provider, not by OneUptime.";

/// No authenticator app has the ID a validation names (Node's
/// `UserTotpAuthAPI`).
pub const TOTP_AUTH_NOT_FOUND_MESSAGE: &str = "TOTP auth not found";

/// The authenticator app a validation names is somebody else's.
pub const TWO_FACTOR_AUTH_NOT_FOUND_MESSAGE: &str = "Two factor auth not found";

/// The code is not one the authenticator app shows now.
pub const INVALID_TOTP_CODE_MESSAGE: &str = "Invalid code";

/// How long a set-password link works, in days (Node's
/// `SET_PASSWORD_LINK_EXPIRY_DAYS`).
pub const SET_PASSWORD_LINK_EXPIRY_DAYS: i64 = 7;

/// An account with a password has no set-password link to copy (Node's
/// `SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE`).
pub const SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE: &str = "This user already has a password, so there is no set-password link to copy. Send them a password reset link from their Authentication page instead.";

/// A master admin may not stop requiring two-factor authentication of a
/// master admin the server requires it of (Node's
/// `MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE`).
pub const MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE: &str = "This server requires two-factor authentication of every master admin, so it stays required of this account. Stop requiring it of every master admin in the Admin Dashboard, under Settings > Authentication, first.";

/// What clearing somebody's sign-in answers when its confirmation of a
/// master admin's is not true or false.
pub const CLEAR_LOCAL_SIGN_IN_CONFIRMATION_NOT_BOOLEAN_MESSAGE: &str = "Say whether you confirm clearing a master admin's sign-in settings with true or false (isMasterAdminConfirmed).";

/// Refusal when a master admin asks to email a set-first-password link while
/// the server cannot send email (`SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE`, #13890).
pub const SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE: &str =
    "This server cannot send email yet. Set up email under Settings > Emails.";

/// Refusal when a master admin asks to email a password reset link while
/// the server cannot send email (`PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE`, #13890).
pub const PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE: &str = "This server cannot send email yet, so no password reset link was emailed. Set up email under Settings > Emails, or set their password yourself.";

/// Refusal when a master admin tries to clear their own local sign-in settings.
pub const CLEAR_OWN_LOCAL_SIGN_IN_MESSAGE: &str =
    "You cannot clear your own sign-in settings here. Change them in User Profile, under Security.";

/// Refusal when clearing a master admin's local sign-in without explicit confirmation.
pub const CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE: &str = "This person is a master admin. Confirm that you mean to clear a master admin's sign-in settings, then try again.";

/// Refusal when an API key or delegated MCP token tries to manage backup codes.
pub const BACKUP_CODES_SESSION_ONLY_MESSAGE: &str = "API keys and delegated tokens cannot manage two-factor backup codes. Sign in to your session instead.";

/// Refusal when an anonymous request accesses backup codes.
pub const BACKUP_CODES_UNAUTHENTICATED_MESSAGE: &str = "You are not authenticated. Please sign in.";

/// Mounts all User, 2FA, Notification, ApiKey, and ChannelVerification routes.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
    routes_without_webauthn()
        .route(
            "/user-webauthn/generate-registration-options",
            post(webauthn_generate_registration_options),
        )
        .route(
            "/user-webauthn/verify-registration",
            post(webauthn_verify_registration),
        )
}

/// All user/2FA/notification routes except `/user-webauthn/*`, which `ou-auth`
/// owns with full attestation verification in the composed server.
pub(crate) fn routes_without_webauthn() -> Router<Arc<CoreDomainState>> {
    let mut router = Router::new()
        // UserAPI — self
        .route("/user/sign-in-management", get(sign_in_management))
        .route("/user/two-factor-auth-status", get(two_factor_auth_status))
        .route(
            "/user/reauthentication",
            get(get_reauthentication).post(post_reauthentication),
        )
        .route(
            "/user/reauthentication/webauthn-options",
            post(reauthentication_webauthn_options),
        )
        .route("/user/bulk-update-profiles", post(bulk_update_profiles))
        .route("/user/profile-picture/{userId}", get(profile_picture))
        // UserAPI — admin
        .route("/user/{userId}/projects", post(admin_user_projects))
        .route(
            "/user/{userId}/remove-from-project",
            post(admin_remove_user_from_project),
        )
        .route(
            "/user/{userId}/authentication-status",
            get(admin_authentication_status),
        )
        .route("/user/{userId}/set-password", post(admin_set_password))
        .route(
            "/user/{userId}/send-password-reset-link",
            post(admin_send_password_reset_link),
        )
        .route(
            "/user/{userId}/set-password-link",
            post(admin_set_password_link),
        )
        .route(
            "/user/{userId}/set-two-factor-auth-required",
            post(admin_set_two_factor_auth_required),
        )
        .route(
            "/user/{userId}/reset-two-factor-auth",
            post(admin_reset_two_factor_auth),
        )
        .route(
            "/user/{userId}/clear-local-sign-in",
            post(admin_clear_local_sign_in),
        )
        // 2FA
        .route("/user-totp-auth/validate", post(validate_totp))
        .route(
            "/user-two-factor-backup-code/generate",
            post(generate_user_backup_codes),
        )
        .route(
            "/user-two-factor-backup-code/status",
            get(backup_codes_status),
        )
        // User notification settings, admin methods, custom channels
        .route(
            "/user-notification-setting/reduce-routine-emails",
            post(reduce_routine_emails),
        )
        .route(
            "/user-notification-method-admin/user/{userId}",
            get(admin_list_notification_methods).post(admin_add_notification_method),
        )
        .route(
            "/user-notification-method-admin/user/{userId}/{methodType}/{methodId}/deletion-impact",
            get(admin_notification_method_deletion_impact),
        )
        .route(
            "/user-notification-method-admin/user/{userId}/{methodType}/{methodId}/resend-verification-code",
            post(admin_resend_notification_method_code),
        )
        .route(
            "/user-notification-method-admin/user/{userId}/{methodType}/{methodId}",
            put(admin_update_notification_method).delete(admin_delete_notification_method),
        )
        .route(
            "/custom-notification-channel/available",
            post(custom_channel_available),
        )
        .route("/custom-notification-channel/test", post(custom_channel_test))
        .route(
            "/custom-notification-channel/instance/test",
            post(custom_channel_instance_test),
        )
        .route(
            "/custom-notification-channel/page/{notificationId}/{action}",
            post(custom_channel_page_action),
        )
        // ApiKeyAPI
        .route("/api-key/{id}/reset-key", post(reset_api_key))
        // Telegram
        .route(
            "/user-telegram/verification-info",
            post(telegram_verification_info),
        )
        .route(
            "/user-telegram/resend-verification-code",
            post(telegram_resend_verification_code),
        )
        // Workspace & webhook test channels
        .route("/user-slack/test", post(test_slack_channel))
        .route(
            "/user-microsoft-teams/test",
            post(test_microsoft_teams_channel),
        )
        .route("/user-mattermost/test", post(test_mattermost_channel))
        .route("/user-webhook/test", post(test_webhook_channel))
        // Push devices
        .route("/user-push/register", post(push_register))
        .route("/user-push/unregister", post(push_unregister))
        .route("/user-push/subscription-change", post(push_subscription_change))
        .route(
            "/user-push/{deviceId}/test-notification",
            post(push_test_notification),
        )
        .route("/user-push/critical-alerts", post(push_critical_alerts))
        .route(
            "/user-push/critical-alert-preferences",
            post(push_critical_alert_preferences),
        )
        .route("/user-push/{deviceId}/verify", post(push_verify))
        .route("/user-push/{deviceId}/unverify", post(push_unverify));

    // Mount all 5 verifiable channels via shared ChannelVerification engine.
    for kind in [
        VerificationChannelKind::Email,
        VerificationChannelKind::Sms,
        VerificationChannelKind::Call,
        VerificationChannelKind::WhatsApp,
        VerificationChannelKind::IncomingCallNumber,
    ] {
        let prefix = kind.route_prefix();
        router = router
            .route(
                &format!("{prefix}/verify"),
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_channel_verify(st, kind, headers, qp, body).await
                    },
                ),
            )
            .route(
                &format!("{prefix}/resend-verification-code"),
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_channel_resend(st, kind, headers, qp, body).await
                    },
                ),
            )
            .route(
                &format!("{prefix}/verification-status"),
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_channel_status(st, kind, headers, qp, body).await
                    },
                ),
            );
    }

    router
}

// ============================================================================
// ChannelVerification Engine (Shared Exact Invariants)
// ============================================================================

/// Generates a random 6-digit numeric verification code (`000000..=999999`).
pub fn generate_six_digit_code() -> String {
    let n: u32 = rand::thread_rng().gen_range(0..1_000_000);
    format!("{n:06}")
}

/// The digest a row keeps of its 6-digit verification code, as Node's
/// `VerificationCode.hashCode` makes it, so a code either release sent is
/// checked by the other: HMAC-SHA256 under the encryption secret of the
/// scheme version, the row's ID and the code, each prefixed with its length.
pub fn compute_verification_code_digest(
    encryption_secret: &str,
    item_id: &str,
    code: &str,
) -> String {
    let message: String = [
        VERIFICATION_CODE_HASH_SCHEME,
        &item_id.to_ascii_lowercase(),
        code.trim(),
    ]
    .iter()
    .map(|part| format!("{}:{part}", part.encode_utf16().count()))
    .collect();
    hex::encode(ou_crypto::derive_purpose_key(encryption_secret, &message))
}

/// The version of the construction a code's digest is made with (Node's
/// `HASH_SCHEME_VERSION`).
const VERIFICATION_CODE_HASH_SCHEME: &str = "v1";

/// How long the issue time at the head of a Telegram token is, in base 36.
const TELEGRAM_TOKEN_TIME_LENGTH: usize = 8;

/// How long the random part of a Telegram token is: 32 bytes in unpadded
/// base64url.
const TELEGRAM_TOKEN_RANDOM_LENGTH: usize = 43;

/// A token a person sends the Telegram bot to verify their chat, as Node's
/// `TelegramVerificationToken.mint` makes one: the second it was issued in
/// base 36, eight characters long, then 32 random bytes in base64url.
pub fn mint_telegram_verification_token(now_ms: i64) -> String {
    let issued_at = u64::try_from(now_ms.div_euclid(1_000)).unwrap_or(0);
    let mut random = [0u8; 32];
    rand::thread_rng().fill(&mut random[..]);
    format!(
        "{:0>width$}_{}",
        base36(issued_at),
        URL_SAFE_NO_PAD.encode(random),
        width = TELEGRAM_TOKEN_TIME_LENGTH
    )
}

/// When a Telegram token was issued, in milliseconds since the epoch, read
/// from the token as Node's `TelegramVerificationToken.getIssuedAt` reads it;
/// `None` for a token of another shape (one minted before tokens said when).
pub fn telegram_token_issued_at_ms(token: &str) -> Option<i64> {
    let (time, random) = token.split_once('_')?;
    let well_formed = time.len() == TELEGRAM_TOKEN_TIME_LENGTH
        && time
            .bytes()
            .all(|b| b.is_ascii_digit() || b.is_ascii_lowercase())
        && random.len() == TELEGRAM_TOKEN_RANDOM_LENGTH
        && random
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if !well_formed {
        return None;
    }
    let seconds = i64::from_str_radix(time, 36).ok().filter(|s| *s > 0)?;
    seconds.checked_mul(1_000)
}

/// `value` written in base 36, lowercase.
fn base36(mut value: u64) -> String {
    let mut digits = Vec::new();
    loop {
        let digit = u32::try_from(value % 36).unwrap_or(0);
        digits.push(char::from_digit(digit, 36).unwrap_or('0'));
        value /= 36;
        if value == 0 {
            break;
        }
    }
    digits.iter().rev().collect()
}

/// Issues a fresh 6-digit verification challenge for `channel`, enforcing the 60s resend cooldown.
/// Returns the plaintext 6-digit code (for outbound delivery) while storing only the keyed digest.
pub async fn issue_channel_verification_code(
    state: &CoreDomainState,
    mut channel: NotificationChannelRecord,
) -> Result<(NotificationChannelRecord, String), DomainError> {
    // Membership first: a row whose owner left the project is answered like a
    // missing row, saying nothing about it - not even that it is verified.
    if !state
        .store
        .is_active_project_member(&channel.project_id, &channel.user_id)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    if channel.is_verified {
        return Err(DomainError::BadData(
            already_verified_on_resend(channel.kind).to_string(),
        ));
    }

    if let Some(reason) = compute_cannot_send_reason(state, &channel).await? {
        return Err(DomainError::BadData(reason));
    }

    let now_ms = state.now_ms();
    let remaining_secs = resend_retry_after_seconds(
        channel.verification_code_sent_at_ms,
        now_ms,
        state.config.verification_resend_cooldown_seconds,
    );
    if remaining_secs > 0 {
        return Err(DomainError::TooManyRequests(format!(
            "Please wait {remaining_secs} seconds before requesting another verification code."
        )));
    }

    let code = generate_six_digit_code();
    let digest =
        compute_verification_code_digest(&state.config.encryption_secret, &channel.id, &code);
    let expiry_ms = state
        .config
        .verification_code_expiry_minutes
        .saturating_mul(60_000);
    channel.verification_code_digest = Some(digest);
    channel.verification_code_expires_at_ms = Some(now_ms.saturating_add(expiry_ms));
    channel.verification_failed_attempts = 0;
    channel.verification_code_sent_at_ms = Some(now_ms);
    channel.last_send_error = None;
    state
        .store
        .upsert_notification_channel(channel.clone())
        .await?;
    Ok((channel, code))
}

/// What a resend for an already verified row says: each Node channel
/// service's own words (`resendVerificationCode`), where verify answers every
/// channel with `CHANNEL_ALREADY_VERIFIED_MESSAGE`.
pub const fn already_verified_on_resend(kind: VerificationChannelKind) -> &'static str {
    match kind {
        VerificationChannelKind::Email => {
            "This email address is already verified. You can close this dialog."
        }
        VerificationChannelKind::Sms | VerificationChannelKind::Call => {
            "This phone number is already verified. You can close this dialog."
        }
        VerificationChannelKind::WhatsApp => "WhatsApp number already verified",
        VerificationChannelKind::IncomingCallNumber => "Phone Number already verified",
    }
}

/// Seconds before another code may be sent to a row last sent to at
/// `sent_at_ms`, or 0 when a send is allowed now (Node's
/// `getResendRetryAfterSeconds`): at least 1 while the cooldown runs, and the
/// whole cooldown when the send time is in the future - a clock went
/// backwards, which is no reason to send freely.
fn resend_retry_after_seconds(sent_at_ms: Option<i64>, now_ms: i64, cooldown_seconds: i64) -> i64 {
    let Some(sent_at_ms) = sent_at_ms else {
        return 0;
    };
    let elapsed_ms = now_ms.saturating_sub(sent_at_ms);
    if elapsed_ms < 0 {
        return cooldown_seconds;
    }
    let remaining_ms = cooldown_seconds
        .saturating_mul(1_000)
        .saturating_sub(elapsed_ms);
    if remaining_ms <= 0 {
        return 0;
    }
    (remaining_ms + 999) / 1_000
}

async fn load_owned_member_channel(
    state: &CoreDomainState,
    kind: VerificationChannelKind,
    item_id: &str,
    caller_user_id: &str,
) -> Result<NotificationChannelRecord, DomainError> {
    let Some(channel) = state.store.get_notification_channel(kind, item_id).await? else {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    };
    if !channel.user_id.eq_ignore_ascii_case(caller_user_id) {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    if !state
        .store
        .is_active_project_member(&channel.project_id, &channel.user_id)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    Ok(channel)
}

async fn handle_channel_verify(
    state: Arc<CoreDomainState>,
    kind: VerificationChannelKind,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;

    let item_id_raw = payload
        .get("itemId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?;
    let item_id = parse_uuid(item_id_raw, CHANNEL_NOT_FOUND_MESSAGE)?;
    let code = submitted_code(&payload)
        .ok_or_else(|| DomainError::BadData(CHANNEL_NO_CODE_MESSAGE.to_string()))?;
    let code = code.as_str();

    let mut channel = load_owned_member_channel(&state, kind, &item_id, &caller_id).await?;
    if channel.is_verified {
        return Err(DomainError::BadData(
            CHANNEL_ALREADY_VERIFIED_MESSAGE.to_string(),
        ));
    }

    let max_attempts = state.config.verification_max_attempts;
    if channel.verification_failed_attempts >= max_attempts {
        return Err(DomainError::BadData(
            CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE.to_string(),
        ));
    }

    let now_ms = state.now_ms();
    // Missing expiry is treated conservatively as expired (ChannelVerification.ts).
    let Some(expires_at) = channel.verification_code_expires_at_ms else {
        return Err(DomainError::BadData(CHANNEL_EXPIRED_MESSAGE.to_string()));
    };
    // The expiry instant itself is past it (`isCodeExpired`: expiresAt <= now).
    if now_ms >= expires_at {
        return Err(DomainError::BadData(CHANNEL_EXPIRED_MESSAGE.to_string()));
    }

    // Every guess takes its attempt slot before anybody learns whether it was
    // right, so guesses that raced past the gate above together still hold
    // distinct slots and only the first `max_attempts` of them are compared.
    // The store burns the code on the slot that reaches the limit.
    let slot = state
        .store
        .atomic_record_failed_verification_attempt(kind, &channel.id, max_attempts)
        .await?;
    let candidate_digest =
        compute_verification_code_digest(&state.config.encryption_secret, &channel.id, code);
    let code_matches = channel
        .verification_code_digest
        .as_deref()
        .is_some_and(|expected| timing_safe_equal(&candidate_digest, expected));
    judge_attempt(slot.failed_attempts, max_attempts, code_matches)?;

    channel.is_verified = true;
    channel.verification_code_digest = None;
    channel.verification_code_expires_at_ms = None;
    channel.verification_failed_attempts = 0;
    state
        .store
        .upsert_notification_channel(channel.clone())
        .await?;

    let default_paging_ladder = state
        .store
        .get_project(&channel.project_id)
        .await
        .ok()
        .flatten()
        .and_then(|p| p.default_paging_ladder);

    // Best-effort creation of default notification rules for the newly verified
    // channel (Node's `UserNotificationRuleService.addDefaultNotificationRulesForVerifiedMethod`).
    if let Err(err) = state
        .store
        .create_default_notification_rules_for_channel(
            &channel.project_id,
            &channel.user_id,
            kind,
            &channel.id,
            default_paging_ladder.as_ref(),
        )
        .await
    {
        tracing::error!("Failed to create default notification rules on verify: {err}");
    }

    // Verifying an SMS number also verifies self-added UserCall rows with the
    // same phone number (`UserCallService.verifyNumbersProvenBySms`) and
    // returns `{ "alsoVerifiedForCalls": count }`.
    if kind == VerificationChannelKind::Sms {
        let also_verified = match state
            .store
            .verify_matching_call_numbers_for_sms(
                &channel.project_id,
                &channel.user_id,
                &channel.address,
                default_paging_ladder.as_ref(),
            )
            .await
        {
            Ok(count) => count,
            Err(err) => {
                tracing::error!("Failed to auto-verify matching call numbers for SMS: {err}");
                0
            }
        };
        return Ok(Json(json!({ "alsoVerifiedForCalls": also_verified })));
    }

    Ok(Json(json!({})))
}

/// The submitted code as Node reads it (`req.body.code.toString()` after a
/// truthiness check): a non-blank string, or a non-zero number written out,
/// so a client that posts the code as a number is still heard.
fn submitted_code(payload: &serde_json::Map<String, Value>) -> Option<String> {
    match payload.get("code")? {
        Value::String(code) => Some(code.trim().to_string()).filter(|c| !c.is_empty()),
        Value::Number(code) if code.as_f64() != Some(0.0) => Some(code.to_string()),
        _ => None,
    }
}

/// The answer to a guess holding attempt slot `attempt` of a code's
/// `max_attempts` (Node's `ChannelVerification.verifyCode`): a slot past the
/// budget is refused whatever was guessed - only guesses that raced past the
/// attempt gate together get one - and within the budget a wrong code is
/// answered as wrong, the one that spent the last attempt included.
fn judge_attempt(attempt: u32, max_attempts: u32, code_matches: bool) -> Result<(), DomainError> {
    if attempt > max_attempts {
        return Err(DomainError::BadData(
            CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE.to_string(),
        ));
    }
    if !code_matches {
        return Err(DomainError::BadData(
            CHANNEL_INCORRECT_CODE_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

/// Builds a live `ChannelDispatcher` backed by `pool` and this state's secrets/config.
fn public_base_url_of(state: &CoreDomainState) -> String {
    let scheme = match state.config.http_protocol {
        HttpProtocol::Https => "https",
        HttpProtocol::Http => "http",
    };
    format!("{scheme}://{}", state.config.host.trim_end_matches('/'))
}

fn build_live_mail_service(
    state: &CoreDomainState,
    pool: &PgPool,
    env: &EnvSource,
    block_private: bool,
    base_url: &str,
) -> Arc<MailService> {
    let pg_cfg = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        ..PgServiceConfig::default()
    };
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        pg_cfg,
    ));
    let store = Arc::new(PgEmailStore::new(pg_service));
    let transports = Arc::new(ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(block_private),
    ));
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let env_reading = read_server_email_environment(&values);
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: state.config.billing_enabled,
        server_support_email: None,
        year: None,
    };
    Arc::new(MailService::new(
        store,
        transports,
        env_reading,
        render_settings,
        format!("{base_url}/admin"),
    ))
}

fn build_live_channel_dispatcher(state: &CoreDomainState, pool: &PgPool) -> ChannelDispatcher {
    let mut env = EnvSource::from_process_env().unwrap_or_default();
    if !state.config.encryption_secret.is_empty() && env.encryption_secret().is_none() {
        env.set("ENCRYPTION_SECRET", state.config.encryption_secret.clone());
    }
    if let Some(prev) = state.config.previous_encryption_secret.as_ref() {
        if !prev.is_empty() && env.previous_encryption_secret().is_none() {
            env.set("ENCRYPTION_SECRET_PREVIOUS", prev.clone());
        }
    }
    let mut warnings = Vec::new();
    let block_private = env.parse_switch(
        "DATA_SOURCE_BLOCK_PRIVATE_ADDRESSES",
        state.config.billing_enabled,
        false,
        &mut warnings,
    );
    let base_url = public_base_url_of(state);
    let mail_service = build_live_mail_service(state, pool, &env, block_private, &base_url);
    let mut dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(mail_service),
        &env,
        state.config.billing_enabled,
        base_url,
    );
    if let Some(cache) = state.cache.clone() {
        dispatcher = dispatcher.with_cache(cache);
    }
    dispatcher
}

fn decrypt_config_secret(state: &CoreDomainState, raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with(ENCRYPTED_VALUE_PREFIX) && !state.config.encryption_secret.is_empty() {
        decrypt_with_rotation(
            trimmed,
            &state.config.encryption_secret,
            state.config.previous_encryption_secret.as_deref(),
        )
        .ok()
    } else {
        Some(trimmed.to_string())
    }
}

/// Dispatches the freshly issued 6-digit verification code for `channel` through
/// the live notification transports (`#14451` Finding 1) when a PostgreSQL pool is wired.
async fn dispatch_channel_verification_code(
    state: &CoreDomainState,
    channel: &NotificationChannelRecord,
    code: &str,
) {
    let Some(pool) = state.store.pg_pool() else {
        return;
    };
    let destination = channel.address.trim();
    if destination.is_empty() {
        return;
    }
    let dispatcher = build_live_channel_dispatcher(state, pool);
    let about = NotificationAbout {
        project_id: Uuid::parse_str(&channel.project_id).ok(),
        user_id: Uuid::parse_str(&channel.user_id).ok(),
        ..NotificationAbout::default()
    };
    let outcome = match channel.kind {
        VerificationChannelKind::Email => {
            let envelope = build_channel_verification_email(code);
            dispatcher
                .send_email(destination, envelope, &about, None)
                .await
        }
        VerificationChannelKind::Sms | VerificationChannelKind::IncomingCallNumber => {
            let text = build_channel_verification_sms(code);
            dispatcher.send_sms(destination, &text, &about).await
        }
        VerificationChannelKind::Call => {
            let (plain, steps) = build_channel_verification_call(code);
            dispatcher
                .make_call(destination, &plain, &steps, "en", None, &about)
                .await
        }
        VerificationChannelKind::WhatsApp => {
            let wa = build_whatsapp_verification_code(code);
            dispatcher
                .send_whatsapp(
                    destination,
                    &wa.template_key,
                    &wa.language_code,
                    &wa.body_template,
                    &wa.ordered_param_names,
                    &wa.variables,
                    &wa.preview_text,
                    &about,
                )
                .await
        }
    };
    if !outcome.sent {
        tracing::warn!(
            channel_kind = ?channel.kind,
            channel_id = %channel.id,
            status = %outcome.log_status,
            message = %outcome.status_message,
            "Verification code delivery did not succeed"
        );
    }
}

async fn handle_channel_resend(
    state: Arc<CoreDomainState>,
    kind: VerificationChannelKind,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;

    let item_id_raw = payload
        .get("itemId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?;
    let item_id = parse_uuid(item_id_raw, CHANNEL_NOT_FOUND_MESSAGE)?;
    let channel = load_owned_member_channel(&state, kind, &item_id, &caller_id).await?;
    let (updated, code) = issue_channel_verification_code(&state, channel).await?;
    dispatch_channel_verification_code(&state, &updated, &code).await;

    // Where the new code stands, so the dialog shows its times and the next
    // cooldown without asking again (Node's ChannelVerificationResendRoute).
    Ok(Json(verification_status_json(&state, &updated).await?))
}

async fn handle_channel_status(
    state: Arc<CoreDomainState>,
    kind: VerificationChannelKind,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let caller_id = assert_authenticated_user(&props)?;

    let item_id_raw = payload
        .get("itemId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?;
    let item_id = parse_uuid(item_id_raw, CHANNEL_NOT_FOUND_MESSAGE)?;
    let channel = load_owned_member_channel(&state, kind, &item_id, &caller_id).await?;

    Ok(Json(verification_status_json(&state, &channel).await?))
}

const WHO_MAY_TURN_CHANNELS_ON_SENTENCE: &str =
    "A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";
const WHO_MAY_TURN_CALLS_ON_SENTENCE: &str =
    "A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.";
const WHO_CAN_ADD_BALANCE_SENTENCE: &str =
    "A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.";
const WHO_CAN_ADD_TWILIO_SENTENCE: &str =
    "The OneUptime server's administrator can add one in Admin Dashboard > Settings > Call and SMS, or a Project Owner or Project Admin can add one for this project in Project Settings > Notifications > Call and SMS.";

/// Computes why a verification code cannot currently be sent for `channel`, matching
/// Node's `getReasonCodeCannotBeSent` on `UserSmsService`, `UserCallService`,
/// `UserWhatsAppService`, `UserIncomingCallNumberService`, and `UserEmailService`.
pub(crate) async fn compute_cannot_send_reason(
    state: &CoreDomainState,
    channel: &NotificationChannelRecord,
) -> Result<Option<String>, DomainError> {
    if channel.is_verified || channel.kind == VerificationChannelKind::Email {
        return Ok(None);
    }
    let Some(project) = state.store.get_project(&channel.project_id).await? else {
        return Ok(Some("Project not found".to_string()));
    };
    let global = state.store.get_global_config().await?;
    let billing_enabled = state.config.billing_enabled;

    match channel.kind {
        VerificationChannelKind::Email => Ok(None),
        VerificationChannelKind::Sms => {
            if !project.enable_sms_notifications {
                return Ok(Some(format!(
                    "SMS is off in this project. {WHO_MAY_TURN_CHANNELS_ON_SENTENCE}"
                )));
            }
            if !project.project_twilio_can_send_sms
                && project.sms_or_call_balance_cents <= 100
                && billing_enabled
            {
                return Ok(Some(format!(
                    "This project's balance is too low to send SMS. {WHO_CAN_ADD_BALANCE_SENTENCE}"
                )));
            }
            let server_sms_ok = global.twilio_configured && global.sms_set_up_problem.is_none();
            if !project.project_twilio_can_send_sms && !server_sms_ok {
                return Ok(Some(format!(
                    "No Twilio account is set up to send SMS. {WHO_CAN_ADD_TWILIO_SENTENCE}"
                )));
            }
            Ok(None)
        }
        VerificationChannelKind::Call => {
            if !project.enable_call_notifications {
                return Ok(Some(format!(
                    "Phone calls are off in this project. {WHO_MAY_TURN_CALLS_ON_SENTENCE}"
                )));
            }
            if !project.project_twilio_can_send_call
                && project.sms_or_call_balance_cents <= 100
                && billing_enabled
            {
                return Ok(Some(format!(
                    "This project's balance is too low to make phone calls. {WHO_CAN_ADD_BALANCE_SENTENCE}"
                )));
            }
            let server_call_ok = global.twilio_configured && global.call_set_up_problem.is_none();
            if !project.project_twilio_can_send_call && !server_call_ok {
                return Ok(Some(format!(
                    "No Twilio account is set up to make phone calls. {WHO_CAN_ADD_TWILIO_SENTENCE}"
                )));
            }
            Ok(None)
        }
        VerificationChannelKind::WhatsApp => {
            if !project.enable_whatsapp_notifications {
                return Ok(Some(format!(
                    "WhatsApp is off in this project. {WHO_MAY_TURN_CHANNELS_ON_SENTENCE}"
                )));
            }
            if project.sms_or_call_balance_cents <= 100 && billing_enabled {
                return Ok(Some(format!(
                    "This project's balance is too low to send WhatsApp messages. {WHO_CAN_ADD_BALANCE_SENTENCE}"
                )));
            }
            Ok(None)
        }
        VerificationChannelKind::IncomingCallNumber => {
            if !project.enable_sms_notifications {
                return Ok(Some(format!(
                    "Numbers for incoming calls are verified by SMS, which is off in this project. {WHO_MAY_TURN_CHANNELS_ON_SENTENCE}"
                )));
            }
            if !project.project_twilio_can_send_sms
                && project.sms_or_call_balance_cents <= 100
                && billing_enabled
            {
                return Ok(Some(format!(
                    "Numbers for incoming calls are verified by SMS, and this project's balance is too low to send SMS. {WHO_CAN_ADD_BALANCE_SENTENCE}"
                )));
            }
            let server_sms_ok = global.twilio_configured && global.sms_set_up_problem.is_none();
            if !project.project_twilio_can_send_sms && !server_sms_ok {
                return Ok(Some(format!(
                    "Numbers for incoming calls are verified by SMS, and no Twilio account is set up to send SMS. {WHO_CAN_ADD_TWILIO_SENTENCE}"
                )));
            }
            Ok(None)
        }
    }
}

/// Where a row's code stands, in the shape the dashboard's verify dialog
/// reads (Node's `ChannelVerification.getStatus` written out by
/// `VerificationCodeStatusJSON.toJSON`): whether a code is waiting and until
/// when, how long before another may be sent, and `cannotSendReason`.
async fn verification_status_json(
    state: &CoreDomainState,
    channel: &NotificationChannelRecord,
) -> Result<Value, DomainError> {
    if channel.is_verified {
        return Ok(json!({
            "isVerified": true,
            "codeState": "none",
            "codeSentAt": null,
            "codeExpiresAt": null,
            "resendAvailableInSeconds": 0,
            "cannotSendReason": null,
        }));
    }
    let now_ms = state.now_ms();
    let code_state = match channel.verification_code_expires_at_ms {
        Some(expires_at)
            if channel.verification_failed_attempts < state.config.verification_max_attempts =>
        {
            if now_ms >= expires_at {
                "expired"
            } else {
                "active"
            }
        }
        _ => "none",
    };
    let has_code = code_state != "none";
    let cannot_send_reason = compute_cannot_send_reason(state, channel).await?;
    Ok(json!({
        "isVerified": false,
        "codeState": code_state,
        "codeSentAt": channel.verification_code_sent_at_ms.filter(|_| has_code).and_then(iso_millis),
        "codeExpiresAt": channel.verification_code_expires_at_ms.filter(|_| has_code).and_then(iso_millis),
        "resendAvailableInSeconds": resend_retry_after_seconds(
            channel.verification_code_sent_at_ms,
            now_ms,
            state.config.verification_resend_cooldown_seconds,
        ),
        "cannotSendReason": cannot_send_reason,
    }))
}

/// A millisecond timestamp as JavaScript's `Date.toISOString()` writes it.
pub(crate) fn iso_millis(ms: i64) -> Option<String> {
    chrono::DateTime::<chrono::Utc>::from_timestamp_millis(ms)
        .map(|t| t.to_rfc3339_opts(chrono::SecondsFormat::Millis, true))
}

// ============================================================================
// UserAPI — Self & Admin Handlers
// ============================================================================

pub(crate) async fn require_user(
    state: &CoreDomainState,
    user_id: &str,
) -> Result<UserRecord, DomainError> {
    state
        .store
        .get_user(user_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("User not found.".to_string()))
}

async fn is_two_factor_required_for(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<bool, DomainError> {
    Ok(user.is_two_factor_auth_required
        || two_factor_is_required_of(state, two_factor_account(user)).await?)
}

fn verified_two_factor_method_count(user: &UserRecord) -> usize {
    let apps = user
        .totp_authenticators
        .iter()
        .filter(|app| app.is_verified)
        .count();
    let keys = user
        .webauthn_credentials
        .iter()
        .filter(|key| key.is_verified)
        .count();
    apps + keys
}

fn two_factor_auth_status_str(enabled_or_required: bool, verified_count: usize) -> &'static str {
    if !enabled_or_required {
        "NotEnabled"
    } else if verified_count > 0 {
        "EnabledConfigured"
    } else {
        "EnabledPendingSetup"
    }
}

async fn clear_two_factor_wrong_codes(state: &CoreDomainState, user_id: &str) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let normalized = user_id.trim().to_ascii_lowercase();
    for kind in ["authenticator-code", "backup-code"] {
        let key = format!("identity:two-factor-wrong-codes:{{{normalized}}}:{kind}");
        if let Err(err) = cache.delete(&key).await {
            tracing::warn!(error = %err, key = %key, "Failed to clear two-factor wrong-code counter");
        }
    }
}

async fn sign_in_management(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let user = require_user(&state, &uid).await?;
    if user.is_master_admin {
        return Ok(no_cache_json(json!({
            "isManagedBySso": false,
            "ssoProviderNames": [],
            "localSignInProjectNames": [],
        })));
    }
    if state.store.get_global_config().await?.require_sso_for_login {
        return Ok(no_cache_json(json!({
            "isManagedBySso": true,
            "ssoProviderNames": [],
            "localSignInProjectNames": [],
        })));
    }
    let memberships = state.store.list_team_members_for_user(&user.id).await?;
    let project_ids: HashSet<String> = memberships
        .into_iter()
        .map(|m| m.project_id.to_ascii_lowercase())
        .collect();
    let mut sso_provider_names: Vec<String> = Vec::new();
    let mut local_sign_in_project_names: Vec<String> = Vec::new();
    let mut managing_projects = 0usize;
    for pid in project_ids {
        let Some(project) = state
            .store
            .get_project(&pid)
            .await?
            .filter(|p| !p.is_deleted)
        else {
            continue;
        };
        if project.require_sso_for_login && project.manage_sign_in_with_sso {
            managing_projects += 1;
            for provider in project
                .sso_providers
                .iter()
                .chain(project.oidc_providers.iter())
            {
                if provider.get("isEnabled").and_then(Value::as_bool) == Some(true) {
                    if let Some(name) = provider
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        if !sso_provider_names.iter().any(|existing| existing == name) {
                            sso_provider_names.push(name.to_string());
                        }
                    }
                }
            }
        } else if !project.name.trim().is_empty()
            && !local_sign_in_project_names
                .iter()
                .any(|existing| existing == project.name.trim())
        {
            local_sign_in_project_names.push(project.name.trim().to_string());
        }
    }
    sso_provider_names.sort();
    local_sign_in_project_names.sort();
    let is_managed_by_sso = managing_projects > 0 && local_sign_in_project_names.is_empty();
    Ok(no_cache_json(json!({
        "isManagedBySso": is_managed_by_sso,
        "ssoProviderNames": sso_provider_names,
        "localSignInProjectNames": local_sign_in_project_names,
    })))
}

async fn two_factor_auth_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let user = require_user(&state, &uid).await?;
    let required = is_two_factor_required_for(&state, &user).await?;
    let verified_count = verified_two_factor_method_count(&user);
    let status = two_factor_auth_status_str(required, verified_count);
    Ok(no_cache_json(json!({
        "status": status,
        "verifiedMethodCount": verified_count,
    })))
}

/// Where the caller's session stands for Confirm it's you (Node's
/// `GET /user/reauthentication`).
async fn get_reauthentication(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let status = reauthentication::status(&state, &session).await?;
    Ok(no_cache_json(status))
}

/// The caller's session confirms it's theirs (Node's
/// `POST /user/reauthentication`). The body is never logged.
async fn post_reauthentication(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let proof = Proof::from_body(&payload);
    let client = client_ip(&state, &headers, peer);
    let until = reauthentication::confirm(&state, &session, &proof, &client).await?;
    Ok(no_cache_json(
        json!({ "confirmedUntil": iso_millis(until) }),
    ))
}

/// The options for a key's prompt (Node's
/// `POST /user/reauthentication/webauthn-options`).
async fn reauthentication_webauthn_options(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let session = session_of(&props, ReauthenticationPurpose::OwnSignIn)?;
    let client = client_ip(&state, &headers, peer);
    let options =
        reauthentication::webauthn_options(&state, &session, payload.get("kind"), &client).await?;
    Ok(no_cache_json(json!({ "options": options })))
}

const MAX_BULK_USER_PROFILE_ROWS: usize = 500;
const USER_PROJECTS_DEFAULT_LIMIT: usize = 10;

const READER_LANGUAGE_CODES: &[&str] = &[
    "en", "de", "fr", "es", "it", "pt", "nl", "da", "no", "sv", "ru", "ja", "ko", "zh-CN", "zh-TW",
    "hi", "fa", "ar",
];

fn unsupported_user_language_message() -> String {
    format!(
        "Language must be one of: {}. Leave it empty for English.",
        READER_LANGUAGE_CODES.join(", ")
    )
}

fn normalize_user_language_to_store(language: &str) -> Option<String> {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        return None;
    }
    let lower = trimmed.to_ascii_lowercase();
    if matches!(lower.as_str(), "zh-tw" | "zh-hk" | "zh-mo" | "zh-hant")
        || lower.starts_with("zh-hant-")
        || lower.starts_with("zh_hant_")
    {
        return Some("zh-TW".to_string());
    }
    if lower == "zh" || lower.starts_with("zh-") || lower.starts_with("zh_") {
        return Some("zh-CN".to_string());
    }
    if let Some(&exact) = READER_LANGUAGE_CODES
        .iter()
        .find(|&&code| code.eq_ignore_ascii_case(trimmed))
    {
        return Some(exact.to_string());
    }
    let base = lower.split(['-', '_']).next().unwrap_or_default();
    if matches!(base, "no" | "nb" | "nn") {
        return Some("no".to_string());
    }
    READER_LANGUAGE_CODES
        .iter()
        .find(|&&code| code == base)
        .map(|&code| code.to_string())
}

fn is_valid_import_email(email: &str) -> bool {
    let trimmed = email.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

struct CsvProfileRow {
    row_number: usize,
    email: String,
    name: Option<String>,
    phone: Option<String>,
    timezone: Option<String>,
    language: Option<String>,
}

struct CsvProfileParseError {
    row_number: usize,
    email: String,
    message: String,
}

struct CsvProfileParseResult {
    fatal_error: Option<String>,
    rows: Vec<CsvProfileRow>,
    errors: Vec<CsvProfileParseError>,
}

fn parse_csv_lines(csv_text: &str) -> Vec<Vec<String>> {
    let mut rows: Vec<Vec<String>> = Vec::new();
    let mut current_row: Vec<String> = Vec::new();
    let mut current_field = String::new();
    let mut in_quotes = false;
    let text = csv_text.strip_prefix('\u{FEFF}').unwrap_or(csv_text);
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let ch = chars[i];
        if in_quotes {
            if ch == '"' {
                if i + 1 < chars.len() && chars[i + 1] == '"' {
                    current_field.push('"');
                    i += 2;
                    continue;
                }
                in_quotes = false;
            } else {
                current_field.push(ch);
            }
            i += 1;
            continue;
        }
        if ch == '"' {
            in_quotes = true;
        } else if ch == ',' {
            current_row.push(current_field.trim().to_string());
            current_field.clear();
        } else if ch == '\r' || ch == '\n' {
            if ch == '\r' && i + 1 < chars.len() && chars[i + 1] == '\n' {
                i += 1;
            }
            current_row.push(current_field.trim().to_string());
            current_field.clear();
            if current_row.iter().any(|cell| !cell.is_empty()) {
                rows.push(std::mem::take(&mut current_row));
            } else {
                current_row.clear();
            }
        } else {
            current_field.push(ch);
        }
        i += 1;
    }

    current_row.push(current_field.trim().to_string());
    if current_row.iter().any(|cell| !cell.is_empty()) {
        rows.push(current_row);
    }
    rows
}

fn normalize_csv_header(header: &str) -> String {
    header
        .trim()
        .to_ascii_lowercase()
        .chars()
        .filter(|ch| !ch.is_whitespace() && *ch != '_' && *ch != '-')
        .collect()
}

fn parse_user_profile_import_csv(csv_text: &str) -> CsvProfileParseResult {
    let raw_rows = parse_csv_lines(csv_text);
    if raw_rows.is_empty() {
        return CsvProfileParseResult {
            fatal_error: Some(
                "CSV is empty. Add a header row with at least an email column.".to_string(),
            ),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    }

    let header_row: Vec<String> = raw_rows[0]
        .iter()
        .map(|h| normalize_csv_header(h))
        .collect();
    let find_col = |aliases: &[&str]| -> Option<usize> {
        header_row
            .iter()
            .position(|h| aliases.contains(&h.as_str()))
    };

    let Some(email_idx) = find_col(&["email", "emailaddress"]) else {
        return CsvProfileParseResult {
            fatal_error: Some(
                "Missing required \"email\" column in header row. Expected columns: email, name, phone, timezone, language."
                    .to_string(),
            ),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    };

    let name_idx = find_col(&["name", "fullname"]);
    let first_name_idx = find_col(&["firstname", "givenname"]);
    let last_name_idx = find_col(&["lastname", "familyname", "surname"]);
    let phone_idx = find_col(&[
        "phone",
        "phonenumber",
        "companyphonenumber",
        "workphone",
        "mobile",
        "mobilephone",
    ]);
    let timezone_idx = find_col(&["timezone", "tz"]);
    let language_idx = find_col(&["language", "locale"]);

    let data_count = raw_rows.len().saturating_sub(1);
    if data_count > MAX_BULK_USER_PROFILE_ROWS {
        return CsvProfileParseResult {
            fatal_error: Some(format!(
                "CSV has {data_count} rows. Upload at most {MAX_BULK_USER_PROFILE_ROWS} rows at a time."
            )),
            rows: Vec::new(),
            errors: Vec::new(),
        };
    }

    let cell = |cells: &[String], idx: Option<usize>| -> Option<String> {
        idx.and_then(|i| cells.get(i))
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
    };

    let mut rows = Vec::new();
    let mut errors = Vec::new();
    for (offset, cells) in raw_rows.iter().skip(1).enumerate() {
        let row_number = offset + 2;
        let email = cells
            .get(email_idx)
            .map(|s| s.trim().to_string())
            .unwrap_or_default();
        if email.is_empty() {
            errors.push(CsvProfileParseError {
                row_number,
                email: String::new(),
                message: "Missing email address.".to_string(),
            });
            continue;
        }
        let mut name = cell(cells, name_idx);
        if name.is_none() && (first_name_idx.is_some() || last_name_idx.is_some()) {
            let parts: Vec<String> = [cell(cells, first_name_idx), cell(cells, last_name_idx)]
                .into_iter()
                .flatten()
                .collect();
            let combined = parts.join(" ");
            if !combined.trim().is_empty() {
                name = Some(combined.trim().to_string());
            }
        }
        rows.push(CsvProfileRow {
            row_number,
            email,
            name,
            phone: cell(cells, phone_idx),
            timezone: cell(cells, timezone_idx),
            language: cell(cells, language_idx),
        });
    }

    CsvProfileParseResult {
        fatal_error: None,
        rows,
        errors,
    }
}

async fn bulk_update_profiles(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    assert_credential_can_write(&props)?;

    let csv_text = payload.get("csvText").and_then(Value::as_str).unwrap_or("");
    let create_missing_users = payload
        .get("createMissingUsers")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    let parsed = parse_user_profile_import_csv(csv_text);
    if let Some(fatal) = parsed.fatal_error {
        return Err(DomainError::BadData(fatal));
    }

    let mut failed: Vec<Value> = parsed
        .errors
        .into_iter()
        .map(|e| {
            json!({
                "rowNumber": e.row_number,
                "email": e.email,
                "error": e.message,
            })
        })
        .collect();
    let mut updated_count: usize = 0;
    let mut created_count: usize = 0;
    let mut skipped_count: usize = 0;
    let actor_uid = props
        .user_id
        .as_deref()
        .and_then(|s| Uuid::parse_str(s.trim()).ok());

    for row in parsed.rows {
        if !is_valid_import_email(&row.email) {
            failed.push(json!({
                "rowNumber": row.row_number,
                "email": row.email,
                "error": "Invalid email address.",
            }));
            continue;
        }
        if let Some(ref tz) = row.timezone {
            if Tz::from_str(tz.trim()).is_err() {
                failed.push(json!({
                    "rowNumber": row.row_number,
                    "email": row.email,
                    "error": format!(
                        "Unsupported timezone \"{tz}\". Use an IANA timezone such as \"America/New_York\" or \"UTC\"."
                    ),
                }));
                continue;
            }
        }
        let normalized_language = if let Some(ref lang) = row.language {
            match normalize_user_language_to_store(lang) {
                Some(code) => Some(code),
                None => {
                    failed.push(json!({
                        "rowNumber": row.row_number,
                        "email": row.email,
                        "error": unsupported_user_language_message(),
                    }));
                    continue;
                }
            }
        } else {
            None
        };

        let email_lower = row.email.trim().to_ascii_lowercase();
        if let Some(pool) = state.store.pg_pool() {
            let existing = sqlx::query(
                r#"SELECT "_id", "name", "companyPhoneNumber", "timezone", "language"
                   FROM "User"
                   WHERE lower("email") = $1 AND "deletedAt" IS NULL
                   LIMIT 1"#,
            )
            .bind(&email_lower)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;

            if let Some(existing_row) = existing {
                let existing_id: Uuid = existing_row
                    .try_get("_id")
                    .map_err(|e| DomainError::Internal(e.to_string()))?;
                let cur_name: String = existing_row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let cur_phone: String = existing_row
                    .try_get::<Option<String>, _>("companyPhoneNumber")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let cur_tz: String = existing_row
                    .try_get::<Option<String>, _>("timezone")
                    .ok()
                    .flatten()
                    .unwrap_or_default();
                let cur_lang: String = existing_row
                    .try_get::<Option<String>, _>("language")
                    .ok()
                    .flatten()
                    .unwrap_or_default();

                let new_name = row.name.as_deref().filter(|n| *n != cur_name.as_str());
                let new_phone = row.phone.as_deref().filter(|p| *p != cur_phone.as_str());
                let new_tz = row.timezone.as_deref().filter(|t| *t != cur_tz.as_str());
                let new_lang = normalized_language
                    .as_deref()
                    .filter(|l| *l != cur_lang.as_str());

                if new_name.is_none()
                    && new_phone.is_none()
                    && new_tz.is_none()
                    && new_lang.is_none()
                {
                    skipped_count += 1;
                    continue;
                }

                let res = sqlx::query(
                    r#"UPDATE "User"
                       SET "name" = COALESCE($2, "name"),
                           "companyPhoneNumber" = COALESCE($3, "companyPhoneNumber"),
                           "isCompanyPhoneNumberAddedByAdmin" = CASE WHEN $3 IS NOT NULL THEN true ELSE "isCompanyPhoneNumberAddedByAdmin" END,
                           "timezone" = COALESCE($4, "timezone"),
                           "language" = COALESCE($5, "language"),
                           "version" = "version" + 1,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(existing_id)
                .bind(new_name)
                .bind(new_phone)
                .bind(new_tz)
                .bind(new_lang)
                .execute(pool)
                .await;
                match res {
                    Ok(_) => updated_count += 1,
                    Err(err) => failed.push(json!({
                        "rowNumber": row.row_number,
                        "email": row.email,
                        "error": err.to_string(),
                    })),
                }
            } else if create_missing_users {
                let new_id = Uuid::new_v4();
                let slug = Slug::get_slug(&email_lower, Some(100));
                let res = sqlx::query(
                    r#"INSERT INTO "User" (
                           "_id", "email", "slug", "name", "companyPhoneNumber",
                           "isCompanyPhoneNumberAddedByAdmin", "timezone", "language",
                           "isEmailVerified", "isBlocked", "isMasterAdmin",
                           "enableTwoFactorAuth", "isPasswordGenerated",
                           "createdByUserId", "version", "createdAt", "updatedAt"
                       ) VALUES (
                           $1, $2, $3, $4, $5, $6, $7, $8,
                           false, false, false, false, false,
                           $9, 1, now(), now()
                       )"#,
                )
                .bind(new_id)
                .bind(&email_lower)
                .bind(slug)
                .bind(row.name.as_deref())
                .bind(row.phone.as_deref())
                .bind(row.phone.is_some())
                .bind(row.timezone.as_deref())
                .bind(normalized_language.as_deref())
                .bind(actor_uid)
                .execute(pool)
                .await;
                match res {
                    Ok(_) => created_count += 1,
                    Err(err) => failed.push(json!({
                        "rowNumber": row.row_number,
                        "email": row.email,
                        "error": err.to_string(),
                    })),
                }
            } else {
                skipped_count += 1;
            }
        } else if let Some(mut user) = state.store.find_user_by_email(&email_lower).await? {
            let mut changed = false;
            if let Some(ref name) = row.name {
                if name != &user.name {
                    user.name = name.clone();
                    changed = true;
                }
            }
            if let Some(ref tz) = row.timezone {
                if user.timezone.as_deref() != Some(tz.as_str()) {
                    user.timezone = Some(tz.clone());
                    changed = true;
                }
            }
            if !changed && row.phone.is_none() && normalized_language.is_none() {
                skipped_count += 1;
                continue;
            }
            state.store.upsert_user(user).await?;
            updated_count += 1;
        } else if create_missing_users {
            let mut created = UserRecord::new(
                Uuid::new_v4().to_string(),
                &email_lower,
                row.name.as_deref().unwrap_or(""),
            );
            created.timezone = row.timezone.clone();
            state.store.upsert_user(created).await?;
            created_count += 1;
        } else {
            skipped_count += 1;
        }
    }

    Ok(no_cache_json(json!({
        "updatedCount": updated_count,
        "createdCount": created_count,
        "skippedCount": skipped_count,
        "failed": failed,
    })))
}

/// The picture of a person with none (`Common/UI/Images/users/blank-profile.svg`), and of one
/// whoever asks does not know.
const BLANK_PROFILE_PICTURE: &str = r##"<?xml version='1.0' encoding='utf-8'?>
<svg xmlns="http://www.w3.org/2000/svg" width="401px" height="401px" enable-background="new 312.809 0 401 401" version="1.1" viewBox="312.809 0 401 401">
<g transform="matrix(1.223 0 0 1.223 -467.5 -843.44)">
	<rect x="601.45" y="653.07" width="401" height="401" fill="#E4E6E7"/>
	<path d="m802.38 908.08c-84.515 0-153.52 48.185-157.38 108.62h314.79c-3.87-60.44-72.9-108.62-157.41-108.62z" fill="#AEB4B7"/>
	<path d="m881.37 818.86c0 46.746-35.106 84.641-78.41 84.641s-78.41-37.895-78.41-84.641 35.106-84.641 78.41-84.641c43.31 0 78.41 37.9 78.41 84.64z" fill="#AEB4B7"/>
</g>
</svg>"##;

/// `GET /user/profile-picture/{userId}`: the person's picture to those who know them, and the
/// blank picture to everybody else. Kept by no cache: whoever is let in changes.
async fn profile_picture(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Path(user_id): Path<String>,
) -> Response {
    let picture = match Uuid::parse_str(user_id.trim()) {
        Ok(person) => seen_profile_picture(&state, &headers, &person.to_string())
            .await
            .unwrap_or_else(|error| {
                tracing::error!(%error, "A profile picture could not be read; the blank one is shown.");
                None
            }),
        Err(_) => None,
    };
    let mut response = match picture {
        Some(picture) => build_file_response(&picture, false, false, &headers),
        None => (
            [(header::CONTENT_TYPE, "image/svg+xml")],
            BLANK_PROFILE_PICTURE,
        )
            .into_response(),
    };
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static("no-store, no-cache, must-revalidate"),
    );
    response
}

/// The picture `person` uploaded, when whoever asks may see it
/// (`PendingInviteeProfiles.maySeePicture`): the person themselves, a master admin, and the
/// people of a project they have joined - never a project that has only invited them, nor
/// somebody who only holds their id.
async fn seen_profile_picture(
    state: &CoreDomainState,
    headers: &HeaderMap,
    person: &str,
) -> Result<Option<StoredFileRecord>, DomainError> {
    let Ok(reader) = authenticate(state, headers, HashMap::new(), HashMap::new(), None).await
    else {
        return Ok(None);
    };
    let Ok(reader_id) = assert_authenticated_user(&reader) else {
        return Ok(None);
    };
    if !reader.is_master_admin && !reader_id.eq_ignore_ascii_case(person) {
        let joined: HashSet<String> = state
            .store
            .list_team_members_for_user(person)
            .await?
            .into_iter()
            .filter(|membership| membership.has_accepted_invitation)
            .map(|membership| membership.project_id.to_ascii_lowercase())
            .collect();
        let shares_a_project = !joined.is_empty()
            && state
                .store
                .list_team_members_for_user(&reader_id)
                .await?
                .iter()
                .any(|membership| joined.contains(&membership.project_id.to_ascii_lowercase()));
        if !shares_a_project {
            return Ok(None);
        }
    }
    let Some(user) = state.store.get_user(person).await? else {
        return Ok(None);
    };
    let mime_type = user
        .profile_picture_mime
        .unwrap_or_else(|| "image/png".to_string());
    Ok(user.profile_picture_bytes.map(|bytes| StoredFileRecord {
        id: String::new(),
        project_id: None,
        uploader_user_id: Some(person.to_string()),
        image_access_token: None,
        is_public: false,
        is_icon: false,
        name: "profile-picture".to_string(),
        mime_type,
        bytes,
        readable_record_project_ids: Vec::new(),
    }))
}

fn parse_non_negative_query_usize(
    qp: &HashMap<String, String>,
    key: &str,
    fallback: usize,
) -> usize {
    qp.get(key)
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(fallback)
}

struct GroupedUserProject {
    project_id: String,
    project_name: String,
    project_slug: Option<String>,
    teams: Vec<(String, String)>,
    team_ids_seen: HashSet<String>,
    team_member_ids: Vec<String>,
    has_accepted_invitation: bool,
    pending_team_count: usize,
    joined_at: Option<DateTime<Utc>>,
}

async fn admin_user_projects(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let skip = parse_non_negative_query_usize(&qp, "skip", 0);
    let limit = parse_non_negative_query_usize(&qp, "limit", USER_PROJECTS_DEFAULT_LIMIT);
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    // A read Node opens to the master API key as well (UserAPI).
    assert_master_admin_or_master_api_key(&props)?;

    let mut groups: HashMap<String, GroupedUserProject> = HashMap::new();
    if let Some(pool) = state.store.pg_pool() {
        let uid_uuid = Uuid::parse_str(&target_uid)
            .map_err(|_| DomainError::BadData("Invalid user ID.".to_string()))?;
        let rows = sqlx::query(
            r#"SELECT tm."_id" AS "tmId",
                      tm."projectId",
                      tm."teamId",
                      tm."hasAcceptedInvitation",
                      tm."createdAt",
                      p."name" AS "projectName",
                      p."slug" AS "projectSlug",
                      t."name" AS "teamName"
               FROM "TeamMember" tm
               INNER JOIN "Project" p ON p."_id" = tm."projectId" AND p."deletedAt" IS NULL
               LEFT JOIN "Team" t ON t."_id" = tm."teamId" AND t."deletedAt" IS NULL
               WHERE tm."userId" = $1 AND tm."deletedAt" IS NULL"#,
        )
        .bind(uid_uuid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        for row in rows {
            let tm_id: Uuid = row
                .try_get("tmId")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let project_id: Uuid = row
                .try_get("projectId")
                .map_err(|e| DomainError::Internal(e.to_string()))?;
            let team_id: Option<Uuid> = row.try_get("teamId").ok().flatten();
            let accepted = row
                .try_get::<Option<bool>, _>("hasAcceptedInvitation")
                .ok()
                .flatten()
                .unwrap_or(false);
            let created_at: Option<DateTime<Utc>> = row.try_get("createdAt").ok().flatten();
            let project_name: String = row
                .try_get::<Option<String>, _>("projectName")
                .ok()
                .flatten()
                .unwrap_or_default();
            let project_slug: Option<String> = row.try_get("projectSlug").ok().flatten();
            let team_name: Option<String> = row.try_get("teamName").ok().flatten();

            let pid_str = project_id.to_string();
            let entry = groups
                .entry(pid_str.to_ascii_lowercase())
                .or_insert_with(|| GroupedUserProject {
                    project_id: pid_str.clone(),
                    project_name: project_name.clone(),
                    project_slug: project_slug.clone(),
                    teams: Vec::new(),
                    team_ids_seen: HashSet::new(),
                    team_member_ids: Vec::new(),
                    has_accepted_invitation: false,
                    pending_team_count: 0,
                    joined_at: None,
                });
            if accepted {
                entry.has_accepted_invitation = true;
            } else {
                entry.pending_team_count += 1;
            }
            entry.team_member_ids.push(tm_id.to_string());
            if let Some(ts) = created_at {
                if entry.joined_at.is_none_or(|cur| ts < cur) {
                    entry.joined_at = Some(ts);
                }
            }
            if let Some(tid) = team_id {
                let tid_str = tid.to_string();
                if entry.team_ids_seen.insert(tid_str.to_ascii_lowercase()) {
                    entry.teams.push((tid_str, team_name.unwrap_or_default()));
                }
            }
        }
    } else {
        let memberships = state.store.list_team_members_for_user(&target_uid).await?;
        for m in memberships {
            let pid_lower = m.project_id.to_ascii_lowercase();
            let Some(project) = state.store.get_project(&m.project_id).await? else {
                continue;
            };
            if project.is_deleted {
                continue;
            }
            let teams_in_project = state.store.list_teams_in_project(&project.id).await?;
            let team_name = teams_in_project
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(&m.team_id))
                .map(|t| t.name.clone());
            let entry = groups
                .entry(pid_lower)
                .or_insert_with(|| GroupedUserProject {
                    project_id: project.id.clone(),
                    project_name: project.name.clone(),
                    project_slug: None,
                    teams: Vec::new(),
                    team_ids_seen: HashSet::new(),
                    team_member_ids: Vec::new(),
                    has_accepted_invitation: false,
                    pending_team_count: 0,
                    joined_at: None,
                });
            if m.has_accepted_invitation {
                entry.has_accepted_invitation = true;
            } else {
                entry.pending_team_count += 1;
            }
            entry.team_member_ids.push(m.id.clone());
            if !m.team_id.is_empty() && entry.team_ids_seen.insert(m.team_id.to_ascii_lowercase()) {
                if let Some(tname) = team_name {
                    entry.teams.push((m.team_id.clone(), tname));
                }
            }
        }
    }

    let mut sorted_groups: Vec<GroupedUserProject> = groups.into_values().collect();
    for g in &mut sorted_groups {
        g.teams.sort_by_key(|a| a.1.to_ascii_lowercase());
        g.team_member_ids.sort();
    }
    sorted_groups.sort_by(|a, b| {
        let ka = if a.project_name.trim().is_empty() {
            a.project_id.to_ascii_lowercase()
        } else {
            a.project_name.to_ascii_lowercase()
        };
        let kb = if b.project_name.trim().is_empty() {
            b.project_id.to_ascii_lowercase()
        } else {
            b.project_name.to_ascii_lowercase()
        };
        match (ka.is_empty(), kb.is_empty()) {
            (true, true) => std::cmp::Ordering::Equal,
            (true, false) => std::cmp::Ordering::Greater,
            (false, true) => std::cmp::Ordering::Less,
            (false, false) => ka.cmp(&kb),
        }
    });

    let total = sorted_groups.len();
    let page: Vec<Value> = sorted_groups
        .into_iter()
        .skip(skip)
        .take(limit)
        .map(|g| {
            let row_id = g
                .team_member_ids
                .first()
                .cloned()
                .unwrap_or_else(|| g.project_id.clone());
            let mut project_obj = Map::new();
            project_obj.insert("_id".to_string(), json!(g.project_id));
            project_obj.insert("name".to_string(), json!(g.project_name));
            if let Some(slug) = g.project_slug {
                project_obj.insert("slug".to_string(), json!(slug));
            }
            let teams_json: Vec<Value> = g
                .teams
                .iter()
                .map(|(tid, tname)| {
                    json!({
                        "_id": tid,
                        "name": tname,
                    })
                })
                .collect();
            let mut row = Map::new();
            row.insert("_id".to_string(), json!(row_id));
            row.insert("userId".to_string(), json!(target_uid));
            row.insert("projectId".to_string(), json!(g.project_id));
            row.insert(
                "hasAcceptedInvitation".to_string(),
                json!(g.has_accepted_invitation),
            );
            if let Some(ts) = g.joined_at {
                row.insert(
                    "createdAt".to_string(),
                    json!(ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            row.insert("project".to_string(), Value::Object(project_obj));
            row.insert("teamCount".to_string(), json!(teams_json.len()));
            row.insert("teams".to_string(), Value::Array(teams_json));
            row.insert("pendingTeamCount".to_string(), json!(g.pending_team_count));
            row.insert("teamMemberIds".to_string(), json!(g.team_member_ids));
            Value::Object(row)
        })
        .collect();

    Ok(Json(json!({
        "data": page,
        "count": total,
        "skip": skip,
        "limit": limit,
    })))
}

async fn admin_remove_user_from_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let project_id_raw = payload
        .get("projectId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("projectId is required.".to_string()))?;
    let project_id = parse_uuid(project_id_raw, "Invalid projectId.")?;
    let removed = remove_user_memberships_in_project(&state, &project_id, &target_uid).await?;
    Ok(Json(json!({
        "numberOfMembershipsDeleted": removed,
    })))
}

async fn admin_authentication_status(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let user = require_user(&state, &target_uid).await?;
    let has_password =
        user.password_hash.as_deref().is_some_and(|h| !h.is_empty()) && !user.is_password_generated;
    let two_factor_required = is_two_factor_required_for(&state, &user).await?;
    let verified_count = verified_two_factor_method_count(&user);
    let two_factor_status = two_factor_auth_status_str(two_factor_required, verified_count);
    let has_pending_reset = user
        .reset_password_token_hash
        .as_deref()
        .is_some_and(|h| !h.is_empty())
        && user
            .reset_password_expires_at_ms
            .is_some_and(|exp| exp > state.now_ms());
    let sign_in_managed_by: Option<&'static str> = if user.is_master_admin {
        None
    } else if state.store.get_global_config().await?.require_sso_for_login {
        Some("Server")
    } else if sso_manages_sign_in_of(&state, &user).await? {
        Some("Projects")
    } else {
        None
    };
    Ok(no_cache_json(json!({
        "hasPassword": has_password,
        "isEmailVerified": user.is_email_verified,
        "isTwoFactorAuthEnabled": user.enable_two_factor_auth,
        "twoFactorAuthStatus": two_factor_status,
        "verifiedTwoFactorAuthMethodCount": verified_count,
        "unusedTwoFactorBackupCodeCount": user.backup_code_hashes.len(),
        "hasPendingPasswordResetLink": has_pending_reset,
        "isMasterAdmin": user.is_master_admin,
        "signInManagedBy": sign_in_managed_by,
    })))
}

async fn admin_set_password(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let password = payload
        .get("password")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("Password is required".to_string()))?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    if password.len() < 8 {
        return Err(DomainError::BadData(
            "Password must be at least 8 characters.".to_string(),
        ));
    }
    let mut user = require_user(&state, &target_uid).await?;
    let salt = generate_password_salt();
    let hashed = hash_password(password, &salt, &state.config.encryption_secret)?;
    user.password_salt = Some(salt);
    user.password_hash = Some(hashed);
    user.is_password_generated = false;
    user.has_local_sign_in = true;
    user.reset_password_token_hash = None;
    user.reset_password_expires_at_ms = None;
    let user_email = user.email.clone();
    state.store.upsert_user(user).await?;
    state
        .store
        .revoke_all_user_sessions(&target_uid, "Password changed by admin")
        .await?;
    if !user_email.trim().is_empty() {
        if let Some(pool) = state.store.pg_pool() {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home = public_base_url_of(&state);
            let mail =
                build_live_mail_service(&state, pool, &env, state.config.billing_enabled, &home);
            let _ = send_account_security_email(
                &mail,
                "PasswordChanged.hbs",
                "Your password has been changed",
                &AccountSecurityEmail {
                    to_email: &user_email,
                    home_url: &home,
                    action_url: None,
                    new_email: None,
                    old_email: None,
                    remaining_codes: None,
                },
            )
            .await;
        }
    }
    Ok(Json(json!({})))
}

/// A master admin emails somebody a link to choose their own password
/// (Node's `UserService.sendPasswordResetLink`, #13890): checks that email is
/// configured before minting a token, sends fallibly via `AccountMailer::try_send`,
/// and rolls back the stored reset token if delivery fails.
async fn admin_send_password_reset_link(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let mut user = require_user(&state, &target_uid).await?;
    if user.email.trim().is_empty() {
        return Err(DomainError::BadData(
            "This user has no email address, so a password link cannot be sent to them."
                .to_string(),
        ));
    }
    let has_password = user
        .password_hash
        .as_deref()
        .is_some_and(|hash| !hash.is_empty());
    let not_configured_message = if has_password {
        PASSWORD_RESET_LINK_CANNOT_BE_EMAILED_MESSAGE
    } else {
        SET_PASSWORD_LINK_CANNOT_BE_EMAILED_MESSAGE
    };
    let mailer_configured = state.account_mailer.is_email_configured().await;
    let known_not_set_up = match mailer_configured {
        Some(false) => true,
        Some(true) => false,
        None => state
            .store
            .get_global_config()
            .await
            .ok()
            .is_some_and(|cfg| cfg.email_set_up_problem.is_some()),
    };
    if known_not_set_up {
        return Err(DomainError::BadData(not_configured_message.to_string()));
    }
    let (kind, mail_kind, subject) = if has_password {
        (
            PasswordLink::ResetPassword,
            AccountMailKind::ForgotPassword,
            format!("Password Reset Request for {PRODUCT_NAME}"),
        )
    } else {
        (
            PasswordLink::SetFirstPassword,
            AccountMailKind::SetPassword,
            format!("Set Your Password for {PRODUCT_NAME}"),
        )
    };
    let prev_reset_hash = user.reset_password_token_hash.clone();
    let prev_reset_expires = user.reset_password_expires_at_ms;
    let link = mint_password_link(&state, &mut user, kind);
    state.store.upsert_user(user.clone()).await?;
    if let Err(mail_err) = state
        .account_mailer
        .try_send(AccountMail {
            kind: mail_kind,
            to: user.email.clone(),
            subject,
            link: Some(link),
        })
        .await
    {
        // Best-effort rollback so no dangling reset token remains after delivery failure.
        user.reset_password_token_hash = prev_reset_hash;
        user.reset_password_expires_at_ms = prev_reset_expires;
        if let Err(rollback_err) = state.store.upsert_user(user).await {
            tracing::warn!(
                error = %rollback_err,
                user_id = %target_uid,
                "Failed to roll back password reset token after email delivery failure"
            );
        }
        let message = match mail_err {
            AccountMailError::NotConfigured => not_configured_message.to_string(),
            AccountMailError::DeliveryFailed(reason) => {
                if has_password {
                    format!("The password reset email was not sent. {reason}")
                } else {
                    format!("The email with a link to set their password was not sent. {reason}")
                }
            }
        };
        return Err(DomainError::BadData(message));
    }
    Ok(Json(json!({ "email": user.email })))
}

async fn admin_set_password_link(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // The link signs its holder in to the account: theirs to confirm.
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let mut user = require_user(&state, &target_uid).await?;
    if user
        .password_hash
        .as_deref()
        .is_some_and(|hash| !hash.is_empty())
    {
        return Err(DomainError::BadData(
            SET_PASSWORD_LINK_HAS_PASSWORD_MESSAGE.to_string(),
        ));
    }
    if user.email.trim().is_empty() {
        return Err(DomainError::BadData(
            "This user has no email address, so a password link cannot be made for them."
                .to_string(),
        ));
    }
    let link = mint_password_link(&state, &mut user, PasswordLink::SetFirstPassword);
    state.store.upsert_user(user.clone()).await?;
    Ok(no_store_json(
        StatusCode::OK,
        json!({ "link": link, "email": user.email }),
    ))
}

/// What a password link lets its holder do.
#[derive(Debug, Clone, Copy)]
enum PasswordLink {
    /// Set the first password of an account with none (`/set-password`).
    SetFirstPassword,
    /// Choose a new password (`/reset-password`), as `/forgot-password`'s.
    ResetPassword,
}

/// Mints the link a password link carries (Node's
/// `UserService.mintPasswordLink`): a fresh random token, of which `user`
/// keeps only the hash and when it stops working - as the accounts' reset
/// page reads them - on this server's own address, its configured protocol
/// and host.
fn mint_password_link(
    state: &CoreDomainState,
    user: &mut UserRecord,
    kind: PasswordLink,
) -> String {
    let token = generate_random_secret_uuid();
    let (route, days) = match kind {
        PasswordLink::SetFirstPassword => ("set-password", SET_PASSWORD_LINK_EXPIRY_DAYS),
        PasswordLink::ResetPassword => ("reset-password", RESET_PASSWORD_LINK_EXPIRY_DAYS),
    };
    user.reset_password_token_hash = Some(hash_link_token(&token, &state.config.encryption_secret));
    user.reset_password_expires_at_ms = Some(state.now_ms() + days * 24 * 60 * 60 * 1000);
    format!(
        "{}{}/accounts/{route}/{token}",
        state.config.http_protocol.as_prefix(),
        state.config.host
    )
}

async fn admin_set_two_factor_auth_required(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let required = payload
        .get("isRequired")
        .and_then(Value::as_bool)
        .ok_or_else(|| {
            DomainError::BadData("isRequired is required and must be a boolean.".to_string())
        })?;
    // Taking a step out of somebody's sign-in waits for a confirmation;
    // requiring one does not.
    if !required {
        reauthentication::assert_session_confirmed(&state, &props).await?;
    }
    let mut user = require_user(&state, &target_uid).await?;
    let stays_required = TwoFactorRequirementAccount {
        enable_two_factor_auth: false,
        ..two_factor_account(&user)
    };
    if !required && two_factor_is_required_of(&state, stays_required).await? {
        return Err(DomainError::BadData(
            MASTER_ADMIN_TWO_FACTOR_STAYS_REQUIRED_MESSAGE.to_string(),
        ));
    }
    user.enable_two_factor_auth = required;
    state.store.upsert_user(user).await?;
    if required {
        state
            .store
            .revoke_all_user_sessions(&target_uid, "Two-factor authentication required")
            .await?;
    }
    Ok(Json(json!({})))
}

async fn admin_reset_two_factor_auth(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let mut user = require_user(&state, &target_uid).await?;
    // Node leaves `enableTwoFactorAuth` unchanged while deleting all 2FA credentials.
    user.totp_authenticators.clear();
    user.backup_code_hashes.clear();
    user.backup_codes_total_count = 0;
    user.backup_codes_generated_at_ms = None;
    user.webauthn_credentials.clear();
    state.store.upsert_user(user).await?;
    state
        .store
        .revoke_all_user_sessions(&target_uid, "Two-factor authentication reset")
        .await?;
    clear_two_factor_wrong_codes(&state, &target_uid).await;
    Ok(Json(json!({})))
}

async fn admin_clear_local_sign_in(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let confirmation = payload.get("isMasterAdminConfirmed");
    if confirmation.is_some_and(|value| !value.is_boolean()) {
        return Err(DomainError::BadData(
            CLEAR_LOCAL_SIGN_IN_CONFIRMATION_NOT_BOOLEAN_MESSAGE.to_string(),
        ));
    }
    let is_master_admin_confirmed = confirmation.and_then(Value::as_bool).unwrap_or(false);
    reauthentication::assert_session_confirmed(&state, &props).await?;
    if props
        .user_id
        .as_deref()
        .is_some_and(|caller| caller.eq_ignore_ascii_case(&target_uid))
    {
        return Err(DomainError::BadData(
            CLEAR_OWN_LOCAL_SIGN_IN_MESSAGE.to_string(),
        ));
    }
    let mut user = require_user(&state, &target_uid).await?;
    if user.is_master_admin && !is_master_admin_confirmed {
        return Err(DomainError::BadData(
            CLEAR_MASTER_ADMIN_CONFIRMATION_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let had_password =
        user.password_hash.as_deref().is_some_and(|h| !h.is_empty()) && !user.is_password_generated;
    let had_password_reset_link = user
        .reset_password_token_hash
        .as_deref()
        .is_some_and(|h| !h.is_empty())
        && user
            .reset_password_expires_at_ms
            .is_some_and(|exp| exp > state.now_ms());
    let had_two_factor = user.enable_two_factor_auth;
    let authenticator_app_count = user.totp_authenticators.len();
    let passkey_and_security_key_count = user.webauthn_credentials.len();
    let backup_code_count = user.backup_code_hashes.len();
    let sessions_ended = user.sessions_without_sso;

    user.password_hash = None;
    user.password_salt = None;
    user.is_password_generated = false;
    user.has_local_sign_in = false;
    user.reset_password_token_hash = None;
    user.reset_password_expires_at_ms = None;
    user.enable_two_factor_auth = false;
    user.totp_authenticators.clear();
    user.backup_code_hashes.clear();
    user.backup_codes_total_count = 0;
    user.backup_codes_generated_at_ms = None;
    user.webauthn_credentials.clear();
    user.sessions_without_sso = 0;
    state.store.upsert_user(user).await?;
    clear_two_factor_wrong_codes(&state, &target_uid).await;
    Ok(Json(json!({
        "cleared": {
            "hasPassword": had_password,
            "hasPasswordResetLink": had_password_reset_link,
            "isTwoFactorAuthEnabled": had_two_factor,
            "authenticatorAppCount": authenticator_app_count,
            "passkeyAndSecurityKeyCount": passkey_and_security_key_count,
            "backupCodeCount": backup_code_count,
        },
        "sessionsEnded": sessions_ended,
    })))
}

// ============================================================================
// 2FA Handlers (TOTP, Backup Codes, WebAuthn)
// ============================================================================

/// The code of an authenticator app being set up, which verifies it (Node's
/// `UserTotpAuthAPI` `POST /user-totp-auth/validate`): the app named by its
/// `id`, from its owner's session, on an account whose sign-in single
/// sign-on does not manage, once the session confirmed it's them. It mints
/// the account's backup codes when it has none, and shows them this once.
/// Two-factor authentication is turned on apart, as in Node.
async fn validate_totp(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    let app_id = payload
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let (mut user, app) = state
        .store
        .find_totp_authenticator(app_id)
        .await?
        .ok_or_else(|| DomainError::BadData(TOTP_AUTH_NOT_FOUND_MESSAGE.to_string()))?;
    let caller = props.user_id.as_deref().unwrap_or_default();
    if !caller.eq_ignore_ascii_case(&user.id) {
        return Err(DomainError::BadData(
            TWO_FACTOR_AUTH_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    assert_may_change_local_sign_in(&state, &user).await?;
    reauthentication::assert_confirmed(&state, &props, ReauthenticationPurpose::OwnSignIn).await?;
    if user.email.is_empty() {
        return Err(DomainError::BadData("User email not found".to_string()));
    }
    let code = payload
        .get("code")
        .and_then(Value::as_str)
        .unwrap_or_default();
    if !verify_totp_code(&app.secret, code, state.clock.now_ms() / 1_000) {
        return Err(DomainError::BadData(INVALID_TOTP_CODE_MESSAGE.to_string()));
    }
    let apps = user.totp_authenticators.iter_mut();
    apps.filter(|row| row.id == app.id)
        .for_each(|row| row.is_verified = true);
    let mut backup_codes = Vec::new();
    if user.backup_code_hashes.is_empty() {
        let generated = generate_backup_codes(&user.id, &state.config.encryption_secret);
        let (shown, hashes): (Vec<String>, Vec<String>) = generated.into_iter().unzip();
        user.backup_codes_total_count = hashes.len();
        user.backup_code_hashes = hashes;
        user.backup_codes_generated_at_ms = Some(state.now_ms());
        backup_codes = shown;
    }
    state.store.upsert_user(user).await?;
    Ok(Json(json!({ "backupCodes": backup_codes })))
}

/// Whether single sign-on manages `user`'s sign-in, so their password,
/// passkeys and two-factor authentication are their identity provider's
/// (Node's `SsoManagedSignIn.isManagedBySso`): never a master admin's;
/// everybody else's while the server requires SSO; otherwise while every
/// project they are in requires SSO and manages sign-in with it.
pub(crate) async fn sso_manages_sign_in_of(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<bool, DomainError> {
    if user.is_master_admin {
        return Ok(false);
    }
    if state.store.get_global_config().await?.require_sso_for_login {
        return Ok(true);
    }
    let memberships = state.store.list_team_members_for_user(&user.id).await?;
    let project_ids: HashSet<String> = memberships
        .into_iter()
        .map(|membership| membership.project_id.to_ascii_lowercase())
        .collect();
    let (mut managing, mut others) = (0usize, 0usize);
    for project_id in project_ids {
        let project = state.store.get_project(&project_id).await?;
        match project.filter(|project| !project.is_deleted) {
            Some(p) if p.require_sso_for_login && p.manage_sign_in_with_sso => managing += 1,
            Some(_) => others += 1,
            None => {}
        }
    }
    Ok(managing > 0 && others == 0)
}

/// Refuses a change to `user`'s own sign-in while single sign-on manages it
/// (Node's `SsoManagedSignIn.assertMayChangeLocalSignIn`).
pub(crate) async fn assert_may_change_local_sign_in(
    state: &CoreDomainState,
    user: &UserRecord,
) -> Result<(), DomainError> {
    if sso_manages_sign_in_of(state, user).await? {
        return Err(DomainError::BadData(
            SSO_MANAGED_SIGN_IN_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn assert_backup_code_session(props: &InteractionProps) -> Result<String, DomainError> {
    if props.user_type == UserType::Api
        || props.api_key_id.is_some()
        || props.api_key_name.is_some()
        || props.mcp_oauth_grant_id.is_some()
    {
        return Err(DomainError::NotAuthenticated(
            BACKUP_CODES_SESSION_ONLY_MESSAGE.to_string(),
        ));
    }
    props
        .user_id
        .clone()
        .filter(|u| !u.trim().is_empty())
        .ok_or_else(|| {
            DomainError::NotAuthenticated(BACKUP_CODES_UNAUTHENTICATED_MESSAGE.to_string())
        })
}

async fn generate_user_backup_codes(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_backup_code_session(&props)?;
    let mut user = require_user(&state, &uid).await?;
    assert_may_change_local_sign_in(&state, &user).await?;
    // Node requires reauthentication only when replacing existing unused backup codes.
    if !user.backup_code_hashes.is_empty() {
        reauthentication::assert_confirmed(&state, &props, ReauthenticationPurpose::OwnSignIn)
            .await?;
    }
    let replaced_code_count = user
        .backup_codes_total_count
        .max(user.backup_code_hashes.len());
    let generated = generate_backup_codes(&user.id, &state.config.encryption_secret);
    let plain_codes: Vec<String> = generated.iter().map(|(plain, _)| plain.clone()).collect();
    user.backup_code_hashes = generated.into_iter().map(|(_, h)| h).collect();
    user.backup_codes_total_count = user.backup_code_hashes.len();
    user.backup_codes_generated_at_ms = Some(state.now_ms());
    let user_email = user.email.clone();
    let code_count = user.backup_code_hashes.len();
    state.store.upsert_user(user).await?;
    if !user_email.trim().is_empty() {
        if let Some(pool) = state.store.pg_pool() {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home = public_base_url_of(&state);
            let mail =
                build_live_mail_service(&state, pool, &env, state.config.billing_enabled, &home);
            let (template, subject) = if replaced_code_count > 0 {
                (
                    "TwoFactorBackupCodesRegenerated.hbs",
                    "Your two-factor backup codes were regenerated",
                )
            } else {
                (
                    "TwoFactorBackupCodesCreated.hbs",
                    "Your two-factor backup codes were created",
                )
            };
            let _ = send_account_security_email(
                &mail,
                template,
                subject,
                &AccountSecurityEmail {
                    to_email: &user_email,
                    home_url: &home,
                    action_url: None,
                    new_email: None,
                    old_email: None,
                    remaining_codes: Some(code_count),
                },
            )
            .await;
        }
    }
    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "codes": plain_codes,
            "replacedCodeCount": replaced_code_count,
        }),
    ))
}

async fn backup_codes_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_backup_code_session(&props)?;
    let user = require_user(&state, &uid).await?;
    let unused = user.backup_code_hashes.len();
    let total = user.backup_codes_total_count.max(unused);
    Ok(no_cache_json(json!({
        "total": total,
        "unused": unused,
        "generatedAt": user.backup_codes_generated_at_ms.and_then(iso_millis),
    })))
}

async fn webauthn_generate_registration_options(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let mut user = require_user(&state, &uid).await?;
    // The key is made for this server's own address.
    let relying_party = reauthentication::relying_party(&state)?;
    let challenge = generate_random_secret_uuid();
    user.pending_webauthn_challenge = Some(challenge.clone());
    state.store.upsert_user(user.clone()).await?;
    Ok(Json(json!({
        "challenge": challenge,
        "rp": { "name": relying_party.rp_name, "id": relying_party.rp_id },
        "user": { "id": user.id, "name": user.email, "displayName": user.name },
    })))
}

async fn webauthn_verify_registration(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    let mut user = require_user(&state, &uid).await?;

    let challenge = payload
        .get("challenge")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("challenge is required.".to_string()))?;
    let credential_id = payload
        .get("credentialId")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("credentialId is required.".to_string()))?;
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("Security Key");

    if user.pending_webauthn_challenge.as_deref() != Some(challenge) {
        return Err(DomainError::BadData(
            "WebAuthn registration challenge mismatch or expired.".to_string(),
        ));
    }
    user.pending_webauthn_challenge = None;
    // No attestation is checked here, so the key has no public key, and is
    // not verified: it is neither offered nor accepted.
    user.webauthn_credentials.push(UserWebAuthnCredential {
        // The row's own ID, as `UserWebAuthn._id` is: a new UUID.
        id: Uuid::new_v4().to_string(),
        name: name.to_string(),
        created_at_ms: state.now_ms(),
        credential_id: credential_id.to_string(),
        public_key: String::new(),
        counter: 0,
        is_passkey: false,
        transports: Vec::new(),
        is_verified: false,
    });
    user.enable_two_factor_auth = true;
    state.store.upsert_user(user).await?;
    Ok(Json(json!({
        "verified": true,
        "credentialId": credential_id,
    })))
}

// ============================================================================
// Notification Settings, Admin Methods, Custom Channels
// ============================================================================

async fn reduce_routine_emails(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let uid = assert_authenticated_project_member(&props, &project_id)?;
    let count = state
        .store
        .reduce_routine_emails_for_project(&project_id, &uid)
        .await?;
    Ok(Json(json!({
        "success": true,
        "routineEventTypeCount": count,
    })))
}

const ADMIN_METHOD_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ReadProjectUserNotificationRule",
];

const ADMIN_METHOD_MANAGE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectUserNotificationMethod",
];

async fn allow_unverified_admin_phone_for_server(state: &CoreDomainState) -> bool {
    if state.config.billing_enabled {
        return false;
    }
    state
        .store
        .get_global_config()
        .await
        .map(|cfg| cfg.allow_unverified_admin_phone_notifications)
        .unwrap_or(false)
}

async fn admin_list_notification_methods(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    let is_self = props
        .user_id
        .as_deref()
        .is_some_and(|uid| uid.eq_ignore_ascii_case(&target_uid));
    if is_self {
        assert_authenticated_project_member(&props, &project_id)?;
    } else {
        assert_permitted_in_project(
            &props,
            &project_id,
            ADMIN_METHOD_READ_PERMISSIONS,
            "Only Project Owners or Admins can manage another user's notification methods.",
        )?;
    }
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(
            "This user is not a member of this project.".to_string(),
        ));
    }
    let allow_unverified = allow_unverified_admin_phone_for_server(&state).await;
    let methods: Vec<Value> = state
        .store
        .list_notification_channels_for_user(&project_id, &target_uid)
        .await?
        .iter()
        .filter_map(|ch| admin_method_view(ch, allow_unverified))
        .collect();
    Ok(Json(json!({
        "userId": target_uid,
        "methods": methods,
        "allowUnverifiedAdminPhoneNotifications": allow_unverified,
    })))
}

/// A notification method as an administrator sees it: masked, never the raw
/// address (`UserNotificationMethodAdminService`: "LIST returns masked
/// identifiers only ... the raw column never enters a response body"). The
/// incoming-call number is not a notification method and is not listed.
fn admin_method_view(
    channel: &NotificationChannelRecord,
    allow_unverified_admin_phone: bool,
) -> Option<Value> {
    let (method_type, is_email, is_phone) = match channel.kind {
        VerificationChannelKind::Email => ("Email", true, false),
        VerificationChannelKind::Sms => ("SMS", false, true),
        VerificationChannelKind::Call => ("Call", false, true),
        VerificationChannelKind::WhatsApp => ("WhatsApp", false, false),
        VerificationChannelKind::IncomingCallNumber => return None,
    };
    let is_usable_unverified = !channel.is_verified
        && is_phone
        && allow_unverified_admin_phone
        && channel.is_added_by_admin;
    Some(json!({
        "methodId": channel.id,
        "methodType": method_type,
        "maskedIdentifier": mask_identifier(&channel.address, is_email),
        "isVerified": channel.is_verified,
        "isAddedByAdmin": channel.is_added_by_admin,
        "isUsableUnverified": is_usable_unverified,
        "isAdminAddable": true,
    }))
}

/// What stands in for the hidden part of an identifier (Node's `IDENTIFIER_MASK`).
const IDENTIFIER_MASK: &str = "\u{2022}\u{2022}\u{2022}";

/// Node's `maskIdentifier` for an email address (first character of the
/// local part and the domain) or a phone number (country code and the last
/// four digits); anything shorter or malformed shows less, never more.
fn mask_identifier(value: &str, is_email: bool) -> String {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        return IDENTIFIER_MASK.to_string();
    }
    if is_email {
        return match trimmed.rfind('@') {
            Some(at) if at > 0 => {
                let first: String = trimmed.chars().take(1).collect();
                format!("{first}{IDENTIFIER_MASK}@{}", &trimmed[at + 1..])
            }
            _ => mask_handle(trimmed),
        };
    }
    let digits: String = trimmed.chars().filter(char::is_ascii_digit).collect();
    if digits.len() <= 4 {
        return IDENTIFIER_MASK.to_string();
    }
    let last_four = &digits[digits.len() - 4..];
    let prefix = if digits.len() > 10 {
        format!("+{} ", &digits[..digits.len() - 10])
    } else {
        String::new()
    };
    format!("{prefix}{IDENTIFIER_MASK} {IDENTIFIER_MASK} {last_four}")
}

/// The first two characters of a handle, keeping a leading `@`.
fn mask_handle(handle: &str) -> String {
    let (at, body) = match handle.strip_prefix('@') {
        Some(body) => ("@", body),
        None => ("", handle),
    };
    let start: String = body.chars().take(2).collect();
    format!("{at}{start}{IDENTIFIER_MASK}")
}

async fn admin_add_notification_method(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can add notification methods for another user.",
    )?;
    let method_type = payload
        .get("methodType")
        .and_then(Value::as_str)
        .and_then(VerificationChannelKind::parse_method_type)
        .filter(|k| *k != VerificationChannelKind::IncomingCallNumber)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let value = payload
        .get("value")
        .or_else(|| payload.get("address"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("value is required.".to_string()))?;
    let is_added_by_admin = !props
        .user_id
        .as_deref()
        .is_some_and(|actor| actor.eq_ignore_ascii_case(&target_uid));

    let record = NotificationChannelRecord {
        id: Uuid::new_v4().to_string(),
        kind: method_type,
        project_id,
        user_id: target_uid,
        address: value.to_string(),
        is_verified: false,
        is_added_by_admin,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 0,
    };
    let allow_unverified = allow_unverified_admin_phone_for_server(&state).await;
    let skip_first_code = is_added_by_admin
        && allow_unverified
        && matches!(
            method_type,
            VerificationChannelKind::Sms | VerificationChannelKind::Call
        );
    let saved = if skip_first_code {
        if !state
            .store
            .is_active_project_member(&record.project_id, &record.user_id)
            .await?
        {
            return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
        }
        state
            .store
            .upsert_notification_channel(record.clone())
            .await?;
        record
    } else {
        let (issued, code) = issue_channel_verification_code(&state, record).await?;
        dispatch_channel_verification_code(&state, &issued, &code).await;
        issued
    };
    let view = admin_method_view(&saved, allow_unverified)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    Ok(Json(view))
}

async fn admin_notification_method_deletion_impact(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let kind = VerificationChannelKind::parse_method_type(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can inspect deletion impact.",
    )?;
    let impact = state
        .store
        .get_notification_method_deletion_impact(&project_id, &target_uid, kind, &mid)
        .await?;
    Ok(Json(json!({
        "rulesDeletedCount": impact.rules_deleted_count,
        "coverageLostCount": impact.coverage_lost_count,
        "verifiedMethodCountAfterDeletion": impact.verified_method_count_after_deletion,
        "reachability": impact.reachability,
        "isFallbackEnabled": impact.is_fallback_enabled,
        "isTruncated": impact.is_truncated,
    })))
}

async fn admin_resend_notification_method_code(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let kind = VerificationChannelKind::parse_method_type(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can resend verification codes for another user.",
    )?;
    let channel = state
        .store
        .get_notification_channel(kind, &mid)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && c.user_id.eq_ignore_ascii_case(&target_uid)
        })
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    let (updated, code) = issue_channel_verification_code(&state, channel).await?;
    dispatch_channel_verification_code(&state, &updated, &code).await;
    Ok(Json(json!({})))
}

async fn admin_update_notification_method(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let kind = VerificationChannelKind::parse_method_type(&method_type)
        .filter(|k| *k != VerificationChannelKind::IncomingCallNumber)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can update notification methods.",
    )?;
    let mut channel = state
        .store
        .get_notification_channel(kind, &mid)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && c.user_id.eq_ignore_ascii_case(&target_uid)
        })
        .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
    let allow_unverified = allow_unverified_admin_phone_for_server(&state).await;
    if let Some(addr) = payload
        .get("value")
        .or_else(|| payload.get("address"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        // A new address has to be proved on its own: the code sent to the old
        // one must not verify it, so the row gets a fresh code - sent to the
        // new address, as Node's replace sends one - in place of the old.
        channel.address = addr.to_string();
        channel.is_verified = false;
        channel.is_added_by_admin = !props
            .user_id
            .as_deref()
            .is_some_and(|actor| actor.eq_ignore_ascii_case(&target_uid));
        channel.verification_code_sent_at_ms = None;
        let (issued, code) = issue_channel_verification_code(&state, channel).await?;
        dispatch_channel_verification_code(&state, &issued, &code).await;
        channel = issued;
    } else {
        state
            .store
            .upsert_notification_channel(channel.clone())
            .await?;
    }
    let view = admin_method_view(&channel, allow_unverified)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    Ok(Json(view))
}

async fn admin_delete_notification_method(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let kind = VerificationChannelKind::parse_method_type(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can delete notification methods.",
    )?;
    let exists = state
        .store
        .get_notification_channel(kind, &mid)
        .await?
        .is_some_and(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && c.user_id.eq_ignore_ascii_case(&target_uid)
        });
    if !exists {
        return Err(DomainError::NotFound(
            "Notification method not found.".to_string(),
        ));
    }
    state.store.delete_notification_channel(kind, &mid).await?;
    Ok(Json(json!({})))
}

/// The server's custom channels that are on, for anybody signed in: what
/// their notification methods and on-call rules may offer, by ID and name
/// only (Node's `CustomNotificationChannelService.getChannelsThatAreOn`).
/// Custom channels belong to the server, not to a project. Node lists none
/// while its Enterprise license leaves the feature off, which no setting of
/// this crate says.
async fn custom_channel_available(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_authenticated_user(&props)?;
    let mut channels: Vec<CustomNotificationChannelRecord> = state
        .store
        .list_custom_notification_channels()
        .await?
        .into_iter()
        .filter(|channel| channel.enabled)
        .collect();
    channels.sort_by(|a, b| a.name.cmp(&b.name));
    let channels: Vec<Value> = channels
        .iter()
        .map(|channel| {
            json!({
                "_id": channel.id,
                "name": channel.name,
                "pageEveryoneByDefault": channel.page_everyone_by_default,
            })
        })
        .collect();
    Ok(Json(json!({ "channels": channels })))
}

fn is_valid_custom_channel_page_token(
    state: &CoreDomainState,
    token: &str,
    notification_id: &str,
) -> bool {
    const MAX_PAGE_TOKEN_LEN: usize = 2048;
    if token.is_empty() || token.encode_utf16().count() > MAX_PAGE_TOKEN_LEN {
        return false;
    }
    let now_secs = (state.now_ms() / 1_000) as f64;
    let secrets = std::iter::once(state.config.encryption_secret.as_str())
        .chain(state.config.previous_encryption_secret.as_deref());
    for key in secrets {
        if key.trim().is_empty() {
            continue;
        }
        let Ok(Value::Object(claims)) = verify_hs256_jwt::<Value>(token, key) else {
            continue;
        };
        let not_expired = match claims.get("exp") {
            None => true,
            Some(v) => v.as_f64().is_some_and(|exp| now_secs < exp),
        };
        let already_valid = match claims.get("nbf") {
            None => true,
            Some(v) => v.as_f64().is_some_and(|nbf| nbf <= now_secs),
        };
        let purpose_ok = claims
            .get("purpose")
            .and_then(Value::as_str)
            .is_some_and(|p| matches!(p, "on-call-page" | "custom-channel-page"));
        let notification_matches = claims
            .get("notification")
            .or_else(|| claims.get("notificationId"))
            .and_then(Value::as_str)
            .is_some_and(|n| n.eq_ignore_ascii_case(notification_id));
        if not_expired && already_valid && purpose_ok && notification_matches {
            return true;
        }
    }
    false
}

async fn custom_channel_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin"],
        "Only Project Owners or Admins can test custom notification channels.",
    )?;
    let channel_id = payload
        .get("customNotificationChannelId")
        .or_else(|| payload.get("channelId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("channelId is required.".to_string()))?;

    if let Some(pool) = state.store.pg_pool() {
        let cid = Uuid::parse_str(channel_id).map_err(|_| {
            DomainError::NotFound("Custom notification channel not found.".to_string())
        })?;
        let row = sqlx::query(
            r#"SELECT "name", "webhookUrl", "secret", "transport", "deliveryHealth",
                      "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                      "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                      "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
               FROM "CustomNotificationChannel"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(row) = row else {
            return Err(DomainError::NotFound(
                "Custom notification channel not found.".to_string(),
            ));
        };
        let channel_cfg = custom_channel_config_from_row(&state, cid, &row);
        let project_label = if let Ok(pid) = Uuid::parse_str(&project_id) {
            sqlx::query_scalar::<_, String>(
                r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(pid)
            .fetch_optional(pool)
            .await
            .ok()
            .flatten()
            .unwrap_or_default()
        } else {
            String::new()
        };
        let person = load_custom_channel_person(pool, props.user_id.as_deref()).await;
        let test_payload = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: Utc::now(),
            channel: CustomChannelReference {
                id: cid.to_string(),
                name: channel_cfg.name.clone(),
            },
            project: Some(CustomChannelReference {
                id: project_id.clone(),
                name: project_label,
            }),
            user: person,
        });
        let policy = webhook_ssrf_policy_from_process_env();
        let outcome = send_custom_channel(&policy, &channel_cfg, "test", &test_payload, None).await;
        record_custom_channel_health(
            pool,
            cid,
            channel_cfg.delivery_health.as_ref(),
            &outcome,
            Utc::now(),
        )
        .await;
        return Ok(Json(json!({
            "ok": outcome.delivered,
            "delivered": outcome.delivered,
            "projectId": project_id,
            "channelId": channel_id,
            "statusMessage": outcome.status_message,
            "attempts": outcome.attempts,
            "statusCode": outcome.status_code,
        })));
    }

    Ok(Json(json!({
        "ok": true,
        "projectId": project_id,
        "channelId": channel_id,
    })))
}

async fn custom_channel_instance_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let explicit_url = payload
        .get("url")
        .or_else(|| payload.get("webhookUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let channel_id = payload
        .get("customNotificationChannelId")
        .or_else(|| payload.get("channelId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    if let Some(pool) = state.store.pg_pool() {
        let (channel_cfg, channel_uuid, target_label) = if let Some(cid_str) = channel_id {
            let cid = Uuid::parse_str(cid_str).map_err(|_| {
                DomainError::NotFound("Custom notification channel not found.".to_string())
            })?;
            let row = sqlx::query(
                r#"SELECT "name", "webhookUrl", "secret", "transport", "deliveryHealth",
                          "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                          "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                          "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem"
                   FROM "CustomNotificationChannel"
                   WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(cid)
            .fetch_optional(pool)
            .await
            .map_err(|e| DomainError::Internal(e.to_string()))?;
            let Some(row) = row else {
                return Err(DomainError::NotFound(
                    "Custom notification channel not found.".to_string(),
                ));
            };
            let cfg = custom_channel_config_from_row(&state, cid, &row);
            (cfg, Some(cid), cid_str.to_string())
        } else if let Some(url) = explicit_url {
            let sec = payload
                .get("secret")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let cfg = CustomChannelConfig {
                id: None,
                name: payload
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Custom Channel")
                    .to_string(),
                transport: "http".to_string(),
                webhook_url: Some(url.to_string()),
                secret: sec,
                delivery_health: None,
                mqtt: None,
            };
            (cfg, None, url.to_string())
        } else if let Some(broker_url) = payload
            .get("mqttBrokerUrl")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            let cfg = CustomChannelConfig {
                id: None,
                name: payload
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("Custom Channel")
                    .to_string(),
                transport: "mqtt".to_string(),
                webhook_url: None,
                secret: payload
                    .get("secret")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                delivery_health: None,
                mqtt: Some(MqttChannelConfig {
                    broker_url: broker_url.to_string(),
                    topic_template: payload
                        .get("mqttTopicTemplate")
                        .and_then(Value::as_str)
                        .unwrap_or(DEFAULT_MQTT_TOPIC_TEMPLATE)
                        .to_string(),
                    qos: payload
                        .get("mqttQos")
                        .and_then(Value::as_u64)
                        .and_then(|q| u8::try_from(q).ok())
                        .unwrap_or(DEFAULT_MQTT_QOS),
                    retain: payload
                        .get("mqttRetain")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    client_id_prefix: payload
                        .get("mqttClientIdPrefix")
                        .and_then(Value::as_str)
                        .unwrap_or(DEFAULT_MQTT_CLIENT_ID_PREFIX)
                        .to_string(),
                    username: payload
                        .get("mqttUsername")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    password: payload
                        .get("mqttPassword")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    ca_cert_pem: payload
                        .get("mqttCaCertPem")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    client_cert_pem: payload
                        .get("mqttClientCertPem")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    client_key_pem: payload
                        .get("mqttClientKeyPem")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                }),
            };
            (cfg, None, "mqtt".to_string())
        } else {
            return Err(DomainError::BadData(
                "Custom notification channel URL or ID is required.".to_string(),
            ));
        };

        let person = load_custom_channel_person(pool, props.user_id.as_deref()).await;
        let test_payload = build_custom_channel_test_payload(&CustomChannelTestInput {
            sent_at: Utc::now(),
            channel: CustomChannelReference {
                id: channel_uuid
                    .map(|id| id.to_string())
                    .unwrap_or_else(|| "instance-test".to_string()),
                name: channel_cfg.name.clone(),
            },
            project: None,
            user: person,
        });
        let policy = webhook_ssrf_policy_from_process_env();
        let outcome = send_custom_channel(&policy, &channel_cfg, "test", &test_payload, None).await;
        if let Some(cid) = channel_uuid {
            record_custom_channel_health(
                pool,
                cid,
                channel_cfg.delivery_health.as_ref(),
                &outcome,
                Utc::now(),
            )
            .await;
        }
        return Ok(Json(json!({
            "ok": outcome.delivered,
            "delivered": outcome.delivered,
            "scope": "instance",
            "target": target_label,
            "statusMessage": outcome.status_message,
            "attempts": outcome.attempts,
            "statusCode": outcome.status_code,
        })));
    }

    let target = explicit_url.or(channel_id).unwrap_or("default");
    Ok(Json(json!({
        "ok": true,
        "scope": "instance",
        "target": target,
    })))
}

fn custom_channel_config_from_row(
    state: &CoreDomainState,
    id: Uuid,
    row: &sqlx::postgres::PgRow,
) -> CustomChannelConfig {
    let name: String = row.try_get("name").unwrap_or_default();
    let transport: String = row
        .try_get::<Option<String>, _>("transport")
        .ok()
        .flatten()
        .unwrap_or_else(|| "http".to_string());
    let webhook_url: Option<String> = row.try_get("webhookUrl").ok().flatten();
    let secret_raw: Option<String> = row.try_get("secret").ok().flatten();
    let secret = secret_raw
        .as_deref()
        .and_then(|s| decrypt_config_secret(state, s));
    let delivery_health: Option<Value> = row.try_get("deliveryHealth").ok().flatten();
    let mqtt = if transport.trim().eq_ignore_ascii_case("mqtt") {
        let broker_url: Option<String> = row.try_get("mqttBrokerUrl").ok().flatten();
        broker_url
            .filter(|u| !u.trim().is_empty())
            .map(|broker_url| {
                let topic_template = row
                    .try_get::<Option<String>, _>("mqttTopicTemplate")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_TOPIC_TEMPLATE.to_string());
                let qos = row
                    .try_get::<Option<i32>, _>("mqttQos")
                    .ok()
                    .flatten()
                    .and_then(|q| u8::try_from(q).ok())
                    .unwrap_or(DEFAULT_MQTT_QOS);
                let retain = row
                    .try_get::<Option<bool>, _>("mqttRetain")
                    .ok()
                    .flatten()
                    .unwrap_or(false);
                let client_id_prefix = row
                    .try_get::<Option<String>, _>("mqttClientIdPrefix")
                    .ok()
                    .flatten()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| DEFAULT_MQTT_CLIENT_ID_PREFIX.to_string());
                let username: Option<String> = row.try_get("mqttUsername").ok().flatten();
                let password_raw: Option<String> = row.try_get("mqttPassword").ok().flatten();
                let password = password_raw
                    .as_deref()
                    .and_then(|s| decrypt_config_secret(state, s));
                let ca_cert_pem: Option<String> = row.try_get("mqttCaCertPem").ok().flatten();
                let client_cert_pem: Option<String> =
                    row.try_get("mqttClientCertPem").ok().flatten();
                let client_key_raw: Option<String> = row.try_get("mqttClientKeyPem").ok().flatten();
                let client_key_pem = client_key_raw
                    .as_deref()
                    .and_then(|s| decrypt_config_secret(state, s));
                MqttChannelConfig {
                    broker_url,
                    topic_template,
                    qos,
                    retain,
                    client_id_prefix,
                    username,
                    password,
                    ca_cert_pem,
                    client_cert_pem,
                    client_key_pem,
                }
            })
    } else {
        None
    };
    CustomChannelConfig {
        id: Some(id),
        name,
        transport,
        webhook_url,
        secret,
        delivery_health,
        mqtt,
    }
}

async fn load_custom_channel_person(
    pool: &sqlx::PgPool,
    user_id: Option<&str>,
) -> CustomChannelPerson {
    if let Some(uid_str) = user_id {
        if let Ok(uid) = Uuid::parse_str(uid_str) {
            if let Ok(Some((name, email))) = sqlx::query_as::<_, (Option<String>, Option<String>)>(
                r#"SELECT "name", "email" FROM "User" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
            )
            .bind(uid)
            .fetch_optional(pool)
            .await
            {
                return CustomChannelPerson {
                    id: uid.to_string(),
                    name: name.unwrap_or_default(),
                    email: email.unwrap_or_default(),
                };
            }
        }
    }
    CustomChannelPerson {
        id: user_id.unwrap_or_default().to_string(),
        name: String::new(),
        email: String::new(),
    }
}

/// What a POST to a link of a page sent on a custom channel does.
#[derive(Clone, Copy)]
enum CustomChannelPageAction {
    Acknowledge,
    Escalate,
    Resolve,
}

async fn custom_channel_page_action(
    State(state): State<Arc<CoreDomainState>>,
    Path((notification_id, action)): Path<(String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let nid = parse_uuid(&notification_id, "Invalid notificationId.")?;
    let normalized = action.trim().to_ascii_lowercase();
    // The three links a page on a custom channel carries (Node's
    // `CustomChannelAction`): nothing else is an action.
    let page_action = match normalized.as_str() {
        "acknowledge" => CustomChannelPageAction::Acknowledge,
        "escalate" => CustomChannelPageAction::Escalate,
        "resolve" => CustomChannelPageAction::Resolve,
        _ => {
            return Err(DomainError::BadData(format!(
                "Unknown action: {action}. Use acknowledge, escalate or resolve."
            )))
        }
    };

    let presented_token = qp
        .get("token")
        .or_else(|| qp.get("pageToken"))
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let (authenticated_via_token, session_props) = if let Some(ref token) = presented_token {
        if !is_valid_custom_channel_page_token(&state, token, &nid) {
            return Err(DomainError::NotAuthenticated(
                "Invalid or expired page action token.".to_string(),
            ));
        }
        (true, None)
    } else {
        let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
        (false, Some(props))
    };

    if let Some(pool) = state.store.pg_pool() {
        let timeline_uuid = Uuid::parse_str(&nid)
            .map_err(|_| DomainError::BadData("Invalid notificationId.".to_string()))?;
        let row = sqlx::query(
            r#"SELECT "projectId", "userId", "userNotificationLogId",
                      "triggeredByIncidentId", "triggeredByAlertId",
                      "triggeredByIncidentEpisodeId", "triggeredByAlertEpisodeId"
               FROM "UserOnCallLogTimeline"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(timeline_uuid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(row) = row else {
            return Err(DomainError::NotFound(
                "On-call notification not found.".to_string(),
            ));
        };
        let project_id: Uuid = row
            .try_get("projectId")
            .map_err(|e| DomainError::Internal(e.to_string()))?;
        let owner_user_id: Option<Uuid> = row.try_get("userId").unwrap_or(None);
        let user_log_id: Option<Uuid> = row.try_get("userNotificationLogId").unwrap_or(None);
        let incident_id: Option<Uuid> = row.try_get("triggeredByIncidentId").unwrap_or(None);
        let alert_id: Option<Uuid> = row.try_get("triggeredByAlertId").unwrap_or(None);
        let incident_episode_id: Option<Uuid> =
            row.try_get("triggeredByIncidentEpisodeId").unwrap_or(None);
        let alert_episode_id: Option<Uuid> =
            row.try_get("triggeredByAlertEpisodeId").unwrap_or(None);

        if !authenticated_via_token {
            if let Some(ref props) = session_props {
                let allowed = props.is_root
                    || props.is_master_admin
                    || owner_user_id.is_some_and(|owner| {
                        props
                            .user_id
                            .as_deref()
                            .is_some_and(|caller| caller.eq_ignore_ascii_case(&owner.to_string()))
                    });
                if !allowed {
                    return Err(DomainError::NotAuthorized(
                        "You are not authorized to act on this page.".to_string(),
                    ));
                }
            }
        }

        let actor_user_id = session_props
            .as_ref()
            .and_then(|p| p.user_id.as_deref())
            .and_then(|u| Uuid::parse_str(u).ok())
            .or(owner_user_id);

        let mut action_result = match page_action {
            CustomChannelPageAction::Acknowledge => "acknowledged",
            CustomChannelPageAction::Escalate => "escalated",
            CustomChannelPageAction::Resolve => "resolved",
        };
        let mut action_message = match page_action {
            CustomChannelPageAction::Acknowledge => "Acknowledged.",
            CustomChannelPageAction::Escalate => "Escalated to the next level.",
            CustomChannelPageAction::Resolve => "Resolved.",
        };

        match page_action {
            CustomChannelPageAction::Acknowledge => {
                let already_ack: bool = sqlx::query_scalar(
                    r#"SELECT COALESCE("isAcknowledged", false)
                       FROM "UserOnCallLogTimeline"
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(timeline_uuid)
                .fetch_optional(pool)
                .await
                .ok()
                .flatten()
                .unwrap_or(false);
                if already_ack {
                    action_result = "alreadyAcknowledged";
                    action_message = "This page was already acknowledged.";
                }
                sqlx::query(
                    r#"UPDATE "UserOnCallLogTimeline"
                       SET "isAcknowledged" = true,
                           "acknowledgedAt" = COALESCE("acknowledgedAt", now()),
                           "status" = 'Acknowledged',
                           "statusMessage" = 'Acknowledged via custom notification channel.',
                           "version" = "version" + 1,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(timeline_uuid)
                .execute(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;

                if let Some(log_id) = user_log_id {
                    let _ = sqlx::query(
                        r#"UPDATE "UserOnCallLog"
                           SET "status" = 'Acknowledged',
                               "statusMessage" = 'Acknowledged via custom notification channel.',
                               "acknowledgedAt" = COALESCE("acknowledgedAt", now()),
                               "acknowledgedByUserId" = COALESCE("acknowledgedByUserId", $2),
                               "version" = "version" + 1,
                               "updatedAt" = now()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(log_id)
                    .bind(actor_user_id)
                    .execute(pool)
                    .await;
                }

                // Also transition parent Incident / Alert / Episode to its acknowledged state if still open.
                if let Some(inc_id) = incident_id {
                    let _ = sqlx::query(
                        r#"UPDATE "Incident" i
                           SET "currentIncidentStateId" = ack."_id",
                               "version" = i."version" + 1,
                               "updatedAt" = now()
                           FROM "IncidentState" cur, "IncidentState" ack
                           WHERE i."_id" = $1
                             AND i."projectId" = $2
                             AND i."deletedAt" IS NULL
                             AND cur."_id" = i."currentIncidentStateId"
                             AND ack."projectId" = $2
                             AND ack."isAcknowledgedState" = true
                             AND ack."deletedAt" IS NULL
                             AND COALESCE(cur."order", 0) < COALESCE(ack."order", 0)"#,
                    )
                    .bind(inc_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                }
                if let Some(al_id) = alert_id {
                    let _ = sqlx::query(
                        r#"UPDATE "Alert" a
                           SET "currentAlertStateId" = ack."_id",
                               "version" = a."version" + 1,
                               "updatedAt" = now()
                           FROM "AlertState" cur, "AlertState" ack
                           WHERE a."_id" = $1
                             AND a."projectId" = $2
                             AND a."deletedAt" IS NULL
                             AND cur."_id" = a."currentAlertStateId"
                             AND ack."projectId" = $2
                             AND ack."isAcknowledgedState" = true
                             AND ack."deletedAt" IS NULL
                             AND COALESCE(cur."order", 0) < COALESCE(ack."order", 0)"#,
                    )
                    .bind(al_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                }
                if let Some(ep_id) = incident_episode_id {
                    let _ = sqlx::query(
                        r#"UPDATE "IncidentEpisode" e
                           SET "currentIncidentStateId" = ack."_id",
                               "version" = e."version" + 1,
                               "updatedAt" = now()
                           FROM "IncidentState" cur, "IncidentState" ack
                           WHERE e."_id" = $1
                             AND e."projectId" = $2
                             AND e."deletedAt" IS NULL
                             AND cur."_id" = e."currentIncidentStateId"
                             AND ack."projectId" = $2
                             AND ack."isAcknowledgedState" = true
                             AND ack."deletedAt" IS NULL
                             AND COALESCE(cur."order", 0) < COALESCE(ack."order", 0)"#,
                    )
                    .bind(ep_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                }
                if let Some(ep_id) = alert_episode_id {
                    let _ = sqlx::query(
                        r#"UPDATE "AlertEpisode" e
                           SET "currentAlertStateId" = ack."_id",
                               "version" = e."version" + 1,
                               "updatedAt" = now()
                           FROM "AlertState" cur, "AlertState" ack
                           WHERE e."_id" = $1
                             AND e."projectId" = $2
                             AND e."deletedAt" IS NULL
                             AND cur."_id" = e."currentAlertStateId"
                             AND ack."projectId" = $2
                             AND ack."isAcknowledgedState" = true
                             AND ack."deletedAt" IS NULL
                             AND COALESCE(cur."order", 0) < COALESCE(ack."order", 0)"#,
                    )
                    .bind(ep_id)
                    .bind(project_id)
                    .execute(pool)
                    .await;
                }
            }
            CustomChannelPageAction::Escalate => {
                sqlx::query(
                    r#"UPDATE "UserOnCallLogTimeline"
                       SET "status" = 'Passed On',
                           "statusMessage" = 'Escalated via custom notification channel.',
                           "version" = "version" + 1,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(timeline_uuid)
                .execute(pool)
                .await
                .map_err(|e| DomainError::Internal(e.to_string()))?;

                if let Some(log_id) = user_log_id {
                    let _ = sqlx::query(
                        r#"UPDATE "UserOnCallLog"
                           SET "status" = 'Passed On',
                               "statusMessage" = 'Escalated via custom notification channel.',
                               "version" = "version" + 1,
                               "updatedAt" = now()
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(log_id)
                    .execute(pool)
                    .await;
                }
            }
            CustomChannelPageAction::Resolve => {
                let mut changed = 0u64;
                if let Some(inc_id) = incident_id {
                    if let Ok(Some(res_state_id)) = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "_id" FROM "IncidentState"
                           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                           ORDER BY "order" ASC LIMIT 1"#,
                    )
                    .bind(project_id)
                    .fetch_optional(pool)
                    .await
                    {
                        let upd = sqlx::query(
                            r#"UPDATE "Incident" i
                               SET "currentIncidentStateId" = $2,
                                   "version" = i."version" + 1,
                                   "updatedAt" = now()
                               FROM "IncidentState" cur
                               WHERE i."_id" = $1
                                 AND i."projectId" = $3
                                 AND i."deletedAt" IS NULL
                                 AND cur."_id" = i."currentIncidentStateId"
                                 AND COALESCE(cur."isResolvedState", false) = false"#,
                        )
                        .bind(inc_id)
                        .bind(res_state_id)
                        .bind(project_id)
                        .execute(pool)
                        .await
                        .map_err(|e| DomainError::Internal(e.to_string()))?;
                        changed += upd.rows_affected();
                        if upd.rows_affected() > 0 {
                            let _ = sqlx::query(
                                r#"INSERT INTO "IncidentStateTimeline" (
                                       "_id", "createdAt", "updatedAt", "version",
                                       "projectId", "incidentId", "incidentStateId",
                                       "createdByUserId", "startsAt", "isStatusPageSubscribersNotified"
                                   ) VALUES ($1, now(), now(), 1, $2, $3, $4, $5, now(), false)"#,
                            )
                            .bind(Uuid::new_v4())
                            .bind(project_id)
                            .bind(inc_id)
                            .bind(res_state_id)
                            .bind(actor_user_id)
                            .execute(pool)
                            .await;
                        }
                    }
                }
                if let Some(al_id) = alert_id {
                    if let Ok(Some(res_state_id)) = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "_id" FROM "AlertState"
                           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                           ORDER BY "order" ASC LIMIT 1"#,
                    )
                    .bind(project_id)
                    .fetch_optional(pool)
                    .await
                    {
                        let upd = sqlx::query(
                            r#"UPDATE "Alert" a
                               SET "currentAlertStateId" = $2,
                                   "version" = a."version" + 1,
                                   "updatedAt" = now()
                               FROM "AlertState" cur
                               WHERE a."_id" = $1
                                 AND a."projectId" = $3
                                 AND a."deletedAt" IS NULL
                                 AND cur."_id" = a."currentAlertStateId"
                                 AND COALESCE(cur."isResolvedState", false) = false"#,
                        )
                        .bind(al_id)
                        .bind(res_state_id)
                        .bind(project_id)
                        .execute(pool)
                        .await
                        .map_err(|e| DomainError::Internal(e.to_string()))?;
                        changed += upd.rows_affected();
                        if upd.rows_affected() > 0 {
                            let _ = sqlx::query(
                                r#"INSERT INTO "AlertStateTimeline" (
                                       "_id", "createdAt", "updatedAt", "version",
                                       "projectId", "alertId", "alertStateId",
                                       "createdByUserId", "startsAt"
                                   ) VALUES ($1, now(), now(), 1, $2, $3, $4, $5, now())"#,
                            )
                            .bind(Uuid::new_v4())
                            .bind(project_id)
                            .bind(al_id)
                            .bind(res_state_id)
                            .bind(actor_user_id)
                            .execute(pool)
                            .await;
                        }
                    }
                }
                if let Some(ep_id) = incident_episode_id {
                    if let Ok(Some(res_state_id)) = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "_id" FROM "IncidentState"
                           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                           ORDER BY "order" ASC LIMIT 1"#,
                    )
                    .bind(project_id)
                    .fetch_optional(pool)
                    .await
                    {
                        let upd = sqlx::query(
                            r#"UPDATE "IncidentEpisode" e
                               SET "currentIncidentStateId" = $2,
                                   "version" = e."version" + 1,
                                   "updatedAt" = now()
                               FROM "IncidentState" cur
                               WHERE e."_id" = $1
                                 AND e."projectId" = $3
                                 AND e."deletedAt" IS NULL
                                 AND cur."_id" = e."currentIncidentStateId"
                                 AND COALESCE(cur."isResolvedState", false) = false"#,
                        )
                        .bind(ep_id)
                        .bind(res_state_id)
                        .bind(project_id)
                        .execute(pool)
                        .await
                        .map_err(|e| DomainError::Internal(e.to_string()))?;
                        changed += upd.rows_affected();
                    }
                }
                if let Some(ep_id) = alert_episode_id {
                    if let Ok(Some(res_state_id)) = sqlx::query_scalar::<_, Uuid>(
                        r#"SELECT "_id" FROM "AlertState"
                           WHERE "projectId" = $1 AND "isResolvedState" = true AND "deletedAt" IS NULL
                           ORDER BY "order" ASC LIMIT 1"#,
                    )
                    .bind(project_id)
                    .fetch_optional(pool)
                    .await
                    {
                        let upd = sqlx::query(
                            r#"UPDATE "AlertEpisode" e
                               SET "currentAlertStateId" = $2,
                                   "version" = e."version" + 1,
                                   "updatedAt" = now()
                               FROM "AlertState" cur
                               WHERE e."_id" = $1
                                 AND e."projectId" = $3
                                 AND e."deletedAt" IS NULL
                                 AND cur."_id" = e."currentAlertStateId"
                                 AND COALESCE(cur."isResolvedState", false) = false"#,
                        )
                        .bind(ep_id)
                        .bind(res_state_id)
                        .bind(project_id)
                        .execute(pool)
                        .await
                        .map_err(|e| DomainError::Internal(e.to_string()))?;
                        changed += upd.rows_affected();
                    }
                }
                let _ = sqlx::query(
                    r#"UPDATE "UserOnCallLogTimeline"
                       SET "isAcknowledged" = true,
                           "acknowledgedAt" = COALESCE("acknowledgedAt", now()),
                           "status" = 'Acknowledged',
                           "statusMessage" = 'Resolved via custom notification channel.',
                           "version" = "version" + 1,
                           "updatedAt" = now()
                       WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                )
                .bind(timeline_uuid)
                .execute(pool)
                .await;
                if changed == 0 {
                    action_result = "alreadyResolved";
                    action_message = "Already resolved.";
                }
            }
        }
        return Ok(Json(json!({
            "notificationId": nid,
            "action": normalized,
            "result": action_result,
            "message": action_message,
            "applied": true,
        })));
    }

    Ok(Json(json!({
        "notificationId": nid,
        "action": normalized,
        "applied": true,
    })))
}

// ============================================================================
// ApiKeyAPI's own route: a key made over (hash-only storage, the new secret
// answered once with Cache-Control: no-store). Making a key is BaseAPI's
// create, which the app's table routes answer, as Node's do.
// ============================================================================

async fn reset_api_key(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let key_id = parse_uuid(&id, "Invalid API key ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditProjectApiKey"],
        "You do not have permission to reset project API keys.",
    )?;
    let mut existing = state
        .store
        .get_api_key(&key_id)
        .await?
        .filter(|k| k.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("API key not found.".to_string()))?;
    // The key's new value hands its taker everything the key may do: it goes only to who could
    // give the key each permission it allows, at its labels (Node's
    // `ApiKeyService.onUpdatePermitted`, `ApiKeyPermissionService.assertCallerCanTakeKey`). A key
    // resetting itself holds all of its own; OneUptime and a master admin are not held to it.
    if !props.is_root && !props.is_master_admin {
        let allows = state
            .store
            .api_key_allow_rows(&existing.id, &project_id)
            .await?;
        if let Some(permission) = ou_db_pg::grant_ceiling::first_api_key_permission_not_givable(
            &props,
            &project_id,
            &allows,
        ) {
            return Err(DomainError::NotAuthorized(
                ou_db_pg::grant_ceiling::api_key_take_refused_message(&existing.name, permission),
            ));
        }
    }

    let new_plaintext = generate_random_secret_uuid();
    let new_hash = crate::api_key_hash(&new_plaintext, &state.config.encryption_secret);
    let new_hint = secret_hint(&new_plaintext);
    existing.key_hash = new_hash;
    existing.api_key_hint = new_hint.clone();
    state.store.upsert_api_key(existing).await?;

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "apiKey": new_plaintext,
            "apiKeyHint": new_hint,
        }),
    ))
}

// ============================================================================
// Telegram, Workspace/Webhook Test Channels, and Push Devices
// ============================================================================

async fn telegram_verification_info(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let item_id = parse_uuid(
        payload
            .get("itemId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?,
        CHANNEL_NOT_FOUND_MESSAGE,
    )?;
    let rec = state
        .store
        .get_telegram_channel(&item_id)
        .await?
        .filter(|t| t.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    if !state
        .store
        .is_active_project_member(&rec.project_id, &rec.user_id)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }

    let bot_username = if let Some(pool) = state.store.pg_pool() {
        let server_cfg =
            load_server_telephony_config_with_pool(pool, &|k| std::env::var(k).ok(), |raw| {
                raw.and_then(|s| decrypt_config_secret(&state, &s))
            })
            .await;
        server_cfg.telegram.bot_username
    } else {
        EnvSource::from_process_env()
            .ok()
            .and_then(|e| e.get_non_empty("TELEGRAM_BOT_USERNAME"))
    };

    let info = build_telegram_verification_info(
        &rec.id,
        &rec.verification_token,
        bot_username.as_deref(),
        rec.is_verified,
        (!rec.chat_id.is_empty()).then(|| rec.chat_id.clone()),
    );
    let val = serde_json::to_value(info).map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(Json(val))
}

async fn telegram_resend_verification_code(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let item_id = parse_uuid(
        payload
            .get("itemId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?,
        CHANNEL_NOT_FOUND_MESSAGE,
    )?;
    let mut rec = state
        .store
        .get_telegram_channel(&item_id)
        .await?
        .filter(|t| t.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    // Node's UserTelegramService asks this before membership.
    if rec.is_verified {
        return Err(DomainError::BadData(
            CHANNEL_ALREADY_VERIFIED_MESSAGE.to_string(),
        ));
    }
    if !state
        .store
        .is_active_project_member(&rec.project_id, &rec.user_id)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    // The cooldown runs from the current token's issue, which the token says;
    // a token issued in the future has expired in Node's reading and may be
    // replaced at once.
    let now_ms = state.now_ms();
    let retry_after = resend_retry_after_seconds(
        telegram_token_issued_at_ms(&rec.verification_token).filter(|sent| *sent <= now_ms),
        now_ms,
        state.config.verification_resend_cooldown_seconds,
    );
    if retry_after > 0 {
        return Err(DomainError::TooManyRequests(format!(
            "Please wait {retry_after} seconds before rotating the Telegram verification code."
        )));
    }
    rec.verification_token = mint_telegram_verification_token(now_ms);
    state.store.upsert_telegram_channel(rec.clone()).await?;
    Ok(Json(json!({
        "sent": true,
        "itemId": rec.id,
    })))
}

async fn handle_testable_channel(
    state: Arc<CoreDomainState>,
    kind: &str,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let item_id = parse_uuid(
        payload
            .get("itemId")
            .and_then(Value::as_str)
            .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?,
        CHANNEL_NOT_FOUND_MESSAGE,
    )?;
    let rec = state
        .store
        .get_testable_channel(kind, &item_id)
        .await?
        .filter(|r| r.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    if !state
        .store
        .is_active_project_member(&rec.project_id, &rec.user_id)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }

    if let Some(pool) = state.store.pg_pool() {
        let dispatcher = build_live_channel_dispatcher(&state, pool);
        let about = NotificationAbout {
            project_id: Uuid::parse_str(&rec.project_id).ok(),
            user_id: Uuid::parse_str(&rec.user_id).ok(),
            ..NotificationAbout::default()
        };
        let outcome = match kind {
            "slack" => {
                dispatcher
                    .send_workspace_dm(
                        "Slack",
                        &rec.target,
                        "OneUptime Test Notification",
                        "This is a test notification from OneUptime.",
                        &about,
                    )
                    .await
            }
            "microsoft-teams" => {
                dispatcher
                    .send_workspace_dm(
                        "MicrosoftTeams",
                        &rec.target,
                        "OneUptime Test Notification",
                        "This is a test notification from OneUptime.",
                        &about,
                    )
                    .await
            }
            "mattermost" => {
                dispatcher
                    .send_workspace_dm(
                        "Mattermost",
                        &rec.target,
                        "OneUptime Test Notification",
                        "This is a test notification from OneUptime.",
                        &about,
                    )
                    .await
            }
            "webhook" => {
                let secret = if let Ok(row_uuid) = Uuid::parse_str(&rec.id) {
                    sqlx::query_scalar::<_, Option<String>>(
                        r#"SELECT "secret" FROM "UserWebhook"
                           WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
                    )
                    .bind(row_uuid)
                    .fetch_optional(pool)
                    .await
                    .ok()
                    .flatten()
                    .flatten()
                    .and_then(|s| decrypt_config_secret(&state, &s))
                } else {
                    None
                };
                let test_payload = json!({
                    "event": "test",
                    "itemId": rec.id,
                    "projectId": rec.project_id,
                    "message": "This is a test notification from OneUptime.",
                });
                dispatcher
                    .send_webhook(
                        &rec.target,
                        secret.as_deref(),
                        Some("test"),
                        &test_payload,
                        &about,
                    )
                    .await
            }
            _ => {
                return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
            }
        };
        return Ok(Json(json!({
            "sent": outcome.sent,
            "kind": kind,
            "itemId": rec.id,
            "target": rec.target,
            "status": outcome.log_status,
            "statusMessage": outcome.status_message,
        })));
    }

    Ok(Json(json!({
        "sent": true,
        "kind": kind,
        "itemId": rec.id,
        "target": rec.target,
    })))
}

async fn test_slack_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "slack", headers, qp, body).await
}

async fn test_microsoft_teams_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "microsoft-teams", headers, qp, body).await
}

async fn test_mattermost_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "mattermost", headers, qp, body).await
}

async fn test_webhook_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "webhook", headers, qp, body).await
}

/// Server-wide push notifications disabled message (`PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE`).
const PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE: &str = "Push notifications are turned off on this server. Turn them back on in Admin Dashboard to register devices or send push notifications.";

fn read_stated_critical_alert_flag(raw: Option<&Value>) -> Option<bool> {
    match raw? {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "true" => Some(true),
        Value::String(s) if s == "false" => Some(false),
        _ => None,
    }
}

fn is_mobile_push_device_type(device_type: &str) -> bool {
    matches!(device_type, "ios" | "android" | "expo" | "unifiedpush")
}

fn read_push_project_id(payload: &serde_json::Map<String, Value>) -> Option<String> {
    let raw = payload.get("projectId")?;
    match raw {
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_string())
        }
        Value::Object(map) => map
            .get("value")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string),
        _ => None,
    }
}

fn push_device_token_matches(stored: &str, candidate: &str) -> bool {
    let stored_trimmed = stored.trim();
    let cand_trimmed = candidate.trim();
    if stored_trimmed.is_empty() || cand_trimmed.is_empty() {
        return false;
    }
    if timing_safe_equal(stored_trimmed, cand_trimmed) {
        return true;
    }
    let stored_hash = hash_push_device_token(stored_trimmed);
    if timing_safe_equal(&stored_hash, cand_trimmed) {
        return true;
    }
    let cand_hash = hash_push_device_token(cand_trimmed);
    timing_safe_equal(stored_trimmed, &cand_hash)
}

async fn push_register(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = match read_push_project_id(&payload) {
        Some(raw_pid) => parse_uuid(&raw_pid, "Invalid projectId.")?,
        None => assert_tenant_scoped(&props)?,
    };
    let uid = assert_authenticated_project_member(&props, &project_id)?;

    if state
        .store
        .get_global_config()
        .await?
        .disable_push_notifications
    {
        return Err(DomainError::BadData(
            PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE.to_string(),
        ));
    }

    let token = payload
        .get("deviceToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("deviceToken is required.".to_string()))?;

    let raw_platform = payload
        .get("deviceType")
        .or_else(|| payload.get("platform"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let platform = match raw_platform.as_deref() {
        None => "ios".to_string(),
        Some(kind @ ("web" | "ios" | "android" | "expo" | "unifiedpush")) => kind.to_string(),
        Some(_) => {
            return Err(DomainError::BadData(
                "Invalid deviceType. Must be one of: web, ios, android, expo, unifiedpush."
                    .to_string(),
            ));
        }
    };
    let is_mobile = is_mobile_push_device_type(&platform);
    let stated_critical = read_stated_critical_alert_flag(payload.get("isCriticalAlertEnabled"));

    // Deduplicate existing device by (userId, projectId, deviceToken) or renew `previousDeviceToken`/`oldDeviceToken`.
    let existing_devices = state.store.list_push_devices_for_user(&uid).await?;
    let prev_token = payload
        .get("previousDeviceToken")
        .or_else(|| payload.get("oldDeviceToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty() && !push_device_token_matches(s, token));

    if let Some(mut existing) = existing_devices
        .iter()
        .find(|d| {
            d.project_id.eq_ignore_ascii_case(&project_id)
                && push_device_token_matches(&d.device_token, token)
        })
        .cloned()
    {
        if is_mobile {
            if let Some(flag) = stated_critical {
                existing.critical_alerts_enabled = flag;
            }
            if !existing.is_verified {
                existing.is_verified = true;
            }
            state.store.upsert_push_device(existing.clone()).await?;
        }
        let mut resp = serde_json::Map::new();
        resp.insert("success".to_string(), json!(true));
        resp.insert("deviceId".to_string(), json!(existing.id));
        resp.insert("alreadyRegistered".to_string(), json!(true));
        resp.insert("registered".to_string(), json!(true));
        resp.insert("isVerified".to_string(), json!(existing.is_verified));
        if is_mobile {
            resp.insert(
                "isCriticalAlertEnabled".to_string(),
                json!(existing.critical_alerts_enabled),
            );
        }
        return Ok(Json(Value::Object(resp)));
    }

    if is_mobile {
        if let Some(old_tok) = prev_token {
            if let Some(mut renewed) = existing_devices.into_iter().find(|d| {
                d.project_id.eq_ignore_ascii_case(&project_id)
                    && push_device_token_matches(&d.device_token, old_tok)
            }) {
                renewed.device_token = token.to_string();
                renewed.is_verified = true;
                if let Some(flag) = stated_critical {
                    renewed.critical_alerts_enabled = flag;
                }
                state.store.upsert_push_device(renewed.clone()).await?;
                return Ok(Json(json!({
                    "success": true,
                    "deviceId": renewed.id,
                    "alreadyRegistered": true,
                    "registered": true,
                    "isVerified": true,
                    "isCriticalAlertEnabled": renewed.critical_alerts_enabled,
                })));
            }
        }
    }

    let mut prefs = serde_json::Map::new();
    if let Some(name) = payload
        .get("deviceName")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        prefs.insert("deviceName".to_string(), json!(name));
    }
    if let Some(sound) = payload.get("criticalAlertSound").and_then(Value::as_str) {
        if is_valid_critical_alert_sound(sound) {
            prefs.insert("sound".to_string(), json!(sound.trim()));
        }
    }
    if let Some(vol) = payload.get("criticalAlertVolume").and_then(Value::as_u64) {
        if (10..=100).contains(&vol) {
            prefs.insert("volume".to_string(), json!(vol));
        }
    }

    let critical_enabled = is_mobile && stated_critical.unwrap_or(false);
    let device = PushDeviceRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        user_id: uid,
        device_token: token.to_string(),
        platform,
        is_verified: true,
        critical_alerts_enabled: critical_enabled,
        critical_alert_preferences: Value::Object(prefs),
    };
    state.store.upsert_push_device(device.clone()).await?;

    let mut resp = serde_json::Map::new();
    resp.insert("success".to_string(), json!(true));
    resp.insert("deviceId".to_string(), json!(device.id));
    resp.insert("alreadyRegistered".to_string(), json!(false));
    resp.insert("registered".to_string(), json!(true));
    resp.insert("isVerified".to_string(), json!(true));
    if is_mobile {
        resp.insert(
            "isCriticalAlertEnabled".to_string(),
            json!(critical_enabled),
        );
    }
    Ok(Json(Value::Object(resp)))
}

async fn push_unregister(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let device = if let Some(raw_id) = payload.get("deviceId").and_then(Value::as_str) {
        let device_id = parse_uuid(raw_id, "Invalid deviceId.")?;
        state
            .store
            .get_push_device(&device_id)
            .await?
            .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
            .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?
    } else if let Some(token) = payload
        .get("deviceToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let project_filter = read_push_project_id(&payload);
        state
            .store
            .list_push_devices_for_user(&uid)
            .await?
            .into_iter()
            .find(|d| {
                project_filter
                    .as_deref()
                    .is_none_or(|pid| d.project_id.eq_ignore_ascii_case(pid))
                    && push_device_token_matches(&d.device_token, token)
            })
            .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?
    } else {
        return Err(DomainError::BadData("deviceId is required.".to_string()));
    };
    state.store.delete_push_device(&device.id).await?;
    Ok(Json(json!({ "unregistered": true, "deviceId": device.id })))
}

async fn push_subscription_change(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let new_token = payload
        .get("newDeviceToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let mut device = if let Some(raw_id) = payload.get("deviceId").and_then(Value::as_str) {
        let device_id = parse_uuid(raw_id, "Invalid deviceId.")?;
        let Some(_tok) = new_token else {
            return Err(DomainError::BadData(
                "newDeviceToken is required.".to_string(),
            ));
        };
        state
            .store
            .get_push_device(&device_id)
            .await?
            .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
            .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?
    } else if let Some(old_token) = payload
        .get("oldDeviceToken")
        .or_else(|| payload.get("previousDeviceToken"))
        .or_else(|| payload.get("deviceToken"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        let Some(_tok) = new_token else {
            return Err(DomainError::BadData(
                "newDeviceToken is required.".to_string(),
            ));
        };
        let project_filter = read_push_project_id(&payload);
        state
            .store
            .list_push_devices_for_user(&uid)
            .await?
            .into_iter()
            .find(|d| {
                project_filter
                    .as_deref()
                    .is_none_or(|pid| d.project_id.eq_ignore_ascii_case(pid))
                    && push_device_token_matches(&d.device_token, old_token)
            })
            .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?
    } else {
        return Err(DomainError::BadData("deviceId is required.".to_string()));
    };

    let new_token =
        new_token.ok_or_else(|| DomainError::BadData("newDeviceToken is required.".to_string()))?;
    device.device_token = new_token.to_string();
    state.store.upsert_push_device(device.clone()).await?;
    Ok(Json(json!({ "updated": true, "deviceId": device.id })))
}

async fn push_test_notification(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid deviceId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let device = state
        .store
        .get_push_device(&did)
        .await?
        .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?;

    if state
        .store
        .get_global_config()
        .await?
        .disable_push_notifications
    {
        return Err(DomainError::BadData(
            PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE.to_string(),
        ));
    }

    if let Some(pool) = state.store.pg_pool() {
        let env = EnvSource::from_process_env().unwrap_or_default();
        let expo_token = env.get_non_empty("EXPO_ACCESS_TOKEN");
        let relay_url = env.get_non_empty("PUSH_NOTIFICATION_RELAY_URL");
        let (expo_client, via_relay, _) =
            build_expo_push_client(expo_token.as_deref(), relay_url.as_deref());
        let vapid_subject = env
            .get_non_empty("VAPID_SUBJECT")
            .unwrap_or_else(|| DEFAULT_VAPID_SUBJECT.to_string());
        let vapid_keys = load_or_create_vapid_keys_with_pool(
            pool,
            env.get_non_empty("VAPID_PUBLIC_KEY").as_deref(),
            env.get_non_empty("VAPID_PRIVATE_KEY").as_deref(),
            |plain| {
                if state.config.encryption_secret.is_empty() {
                    Ok(plain.to_string())
                } else {
                    Ok(encrypt_secret_value(plain, &state.config.encryption_secret))
                }
            },
            |raw| {
                decrypt_config_secret(&state, raw)
                    .ok_or_else(|| "Unable to decrypt VAPID private key".to_string())
            },
        )
        .await
        .ok()
        .flatten();

        let sound = device
            .critical_alert_preferences
            .get("sound")
            .or_else(|| device.critical_alert_preferences.get("criticalAlertSound"))
            .and_then(Value::as_str)
            .filter(|s| is_valid_critical_alert_sound(s))
            .map(str::to_string);
        let volume = device
            .critical_alert_preferences
            .get("volume")
            .or_else(|| device.critical_alert_preferences.get("criticalAlertVolume"))
            .and_then(Value::as_u64)
            .filter(|v| (10..=100).contains(v))
            .map(|v| (v as f32) / 100.0);

        let level = if device.critical_alerts_enabled {
            PushDeliveryLevel::Critical
        } else {
            PushDeliveryLevel::Standard
        };
        let mut data = BTreeMap::new();
        data.insert("type".to_string(), "test".to_string());
        data.insert("deviceId".to_string(), device.id.clone());
        let msg = DevicePushMessage {
            device_token: &device.device_token,
            device_type: Some(&device.platform),
            title: "OneUptime Test Notification",
            body: "If you can see this, push notifications are working on this device.",
            url: None,
            level,
            sound_name: sound.as_deref(),
            volume,
            category_id: None,
            data,
        };
        let ssrf_policy = SsrfPolicy::default();
        let outcome = send_push_to_device(
            &msg,
            &expo_client,
            via_relay,
            vapid_keys.as_ref(),
            &vapid_subject,
            true,
            &ssrf_policy,
        )
        .await;

        if outcome.device_gone {
            let _ = deactivate_gone_push_device(pool, &device.device_token, None).await;
        }

        return Ok(Json(json!({
            "sent": outcome.accepted,
            "deviceId": device.id,
            "platform": device.platform,
            "isCriticalAlert": device.critical_alerts_enabled,
            "statusMessage": outcome.status_message,
        })));
    }

    Ok(Json(json!({
        "sent": true,
        "deviceId": device.id,
        "platform": device.platform,
    })))
}

async fn push_critical_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    let raw_flag = payload.get("isEnabled").or_else(|| payload.get("enabled"));
    let enabled = match raw_flag {
        None => true,
        Some(v) => read_stated_critical_alert_flag(Some(v)).ok_or_else(|| {
            DomainError::BadData("isEnabled must be either true or false.".to_string())
        })?,
    };
    let filter_token = payload
        .get("deviceToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let devices = state.store.list_push_devices_for_user(&uid).await?;
    let mut updated_count = 0usize;
    for mut d in devices {
        if let Some(tok) = filter_token {
            if !push_device_token_matches(&d.device_token, tok) {
                continue;
            }
        }
        d.critical_alerts_enabled = enabled;
        state.store.upsert_push_device(d).await?;
        updated_count += 1;
    }
    Ok(Json(json!({
        "success": true,
        "isCriticalAlertEnabled": enabled,
        "criticalAlertsEnabled": enabled,
        "devicesUpdated": updated_count,
    })))
}

async fn push_critical_alert_preferences(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let uid = assert_authenticated_user(&props)?;
    if let Some(sound) = payload
        .get("sound")
        .or_else(|| payload.get("criticalAlertSound"))
    {
        let valid = sound.as_str().is_some_and(is_valid_critical_alert_sound);
        if !valid {
            return Err(DomainError::BadData(
                "Invalid critical alert sound. Choose default, klaxon, siren, digital, smoke_alarm or rising.".to_string(),
            ));
        }
    }
    if let Some(vol) = payload
        .get("volume")
        .or_else(|| payload.get("criticalAlertVolume"))
    {
        let valid = vol.as_i64().is_some_and(|v| (10..=100).contains(&v));
        if !valid {
            return Err(DomainError::BadData(
                "Critical alert volume must be a whole percentage between 10 and 100.".to_string(),
            ));
        }
    }
    let filter_token = payload
        .get("deviceToken")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let filter_device_id = payload
        .get("deviceId")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let devices = state.store.list_push_devices_for_user(&uid).await?;
    let prefs = Value::Object(payload);
    for mut d in devices {
        if let Some(ref tok) = filter_token {
            if !push_device_token_matches(&d.device_token, tok) {
                continue;
            }
        }
        if let Some(ref did) = filter_device_id {
            if !d.id.eq_ignore_ascii_case(did) {
                continue;
            }
        }
        d.critical_alert_preferences = prefs.clone();
        state.store.upsert_push_device(d).await?;
    }
    Ok(Json(json!({ "updated": true, "preferences": prefs })))
}

async fn push_set_verified(
    state: Arc<CoreDomainState>,
    device_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    verified: bool,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid deviceId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_authenticated_user(&props)?;
    let mut device = state
        .store
        .get_push_device(&did)
        .await?
        .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?;
    device.is_verified = verified;
    state.store.upsert_push_device(device.clone()).await?;
    Ok(Json(json!({
        "deviceId": device.id,
        "isVerified": device.is_verified,
    })))
}

async fn push_verify(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    push_set_verified(st, id, headers, qp, true).await
}

async fn push_unverify(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    push_set_verified(st, id, headers, qp, false).await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn answer(result: Result<(), DomainError>) -> Result<(), String> {
        result.map_err(|e| e.to_string())
    }

    /// Guesses that raced past the attempt gate together hold distinct slots;
    /// one past the budget is refused even when it guessed right.
    #[test]
    fn a_slot_past_the_budget_is_refused_even_for_the_right_code() {
        assert_eq!(
            answer(judge_attempt(6, 5, true)),
            Err(CHANNEL_TOO_MANY_ATTEMPTS_MESSAGE.to_string())
        );
    }

    #[test]
    fn the_last_slot_is_still_compared() {
        assert_eq!(answer(judge_attempt(5, 5, true)), Ok(()));
        assert_eq!(
            answer(judge_attempt(5, 5, false)),
            Err(CHANNEL_INCORRECT_CODE_MESSAGE.to_string())
        );
    }

    /// The digest Node's `VerificationCode.hashCode` makes of code 123456 on
    /// this row under this secret, worked out with Node's construction
    /// (`2:v1` `36:<row>` `6:<code>`, HMAC-SHA256, hex): a code either
    /// release sent is checked by the other.
    #[test]
    fn a_codes_digest_is_the_one_node_keeps() {
        let row = "5e000000-0000-4000-8000-000000000001";
        let node = "cafcc3c007f4be39f1170064b4da2c88064986d28e2ca057e962cbea2f3ebeb6";
        assert_eq!(
            compute_verification_code_digest("a node secret", row, "123456"),
            node
        );
        assert_eq!(
            compute_verification_code_digest("a node secret", &row.to_uppercase(), " 123456 "),
            node
        );
        assert_ne!(
            compute_verification_code_digest("another secret", row, "123456"),
            node
        );
    }

    /// A Telegram token says when it was issued, to the second, as Node's
    /// does; a token of another shape says nothing.
    #[test]
    fn a_telegram_token_says_when_it_was_issued() {
        let now_ms = 1_767_225_600_789;
        let token = mint_telegram_verification_token(now_ms);
        assert_eq!(token.len(), 52);
        assert_eq!(token.get(..9), Some("00t85s00_"));
        assert_eq!(telegram_token_issued_at_ms(&token), Some(1_767_225_600_000));
        assert_ne!(token, mint_telegram_verification_token(now_ms));

        // Node's own token, minted at 2026-01-01T00:00:00Z.
        let node = concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA");
        assert_eq!(telegram_token_issued_at_ms(node), Some(1_767_225_600_000));
        for other in [
            "first-token",
            "123456",
            concat!("00T85S00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
            concat!("00t85s00_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA+"),
            concat!("00000000_", "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA"),
        ] {
            assert_eq!(telegram_token_issued_at_ms(other), None, "{other}");
        }
        assert_eq!(base36(0), "0");
    }
}
