//! Wave 1 (`#13739`) — `UserAPI` (self & admin), 2FA (`UserTotpAuth`, `UserTwoFactorBackupCode`,
//! `UserWebAuthn`), `UserNotificationSetting`, `UserNotificationMethodAdmin`,
//! `CustomNotificationChannel`, `ApiKeyAPI`, `ChannelVerification` engine (Email/SMS/Call/WhatsApp/
//! IncomingCallNumber), a person's Telegram chat (`telegram_linking`), the tests they send to
//! their chat tools and their webhook (`test_sends`), and their push devices (`push_devices`).

mod api_keys;
mod profile_admin;
mod push_devices;
mod telegram_linking;
mod test_sends;
#[cfg(test)]
mod tests;
mod two_factor_notifications;

use api_keys::*;
pub(crate) use profile_admin::*;
use push_devices::*;
use telegram_linking::*;
use test_sends::*;
pub use two_factor_notifications::*;

pub(super) use crate::files_settings::build_file_response;
pub(super) use crate::projects::remove_user_memberships_in_project;
pub(super) use crate::reauthentication::{
    self, session_of, two_factor_account, two_factor_is_required_of, Proof, ReauthenticationPurpose,
};
pub(super) use crate::sign_in_clearing;
pub(super) use crate::state::{
    CoreDomainState, CustomNotificationChannelRecord, NotificationChannelRecord, PushDeviceRecord,
    StoredFileRecord, TelegramChannelRecord, TestableChannelRecord, UserRecord,
    VerificationChannelKind,
};
pub(super) use crate::{
    assert_authenticated_project_member, assert_authenticated_user, assert_credential_can_write,
    assert_credentials_present, assert_master_admin, assert_master_admin_or_master_api_key,
    assert_permitted_in_project, assert_tenant_scoped, authenticate, client_ip,
    generate_random_secret_uuid, no_cache_json, no_store_json, parse_json_object, parse_uuid,
    secret_hint, ClientPeer, DomainError, NOT_AUTHORIZED_FOR_PROJECT_MESSAGE,
};
pub(super) use axum::body::Bytes;
pub(super) use axum::extract::{Path, Query, State};
pub(super) use axum::http::{header, HeaderMap, HeaderValue, StatusCode};
pub(super) use axum::response::{IntoResponse, Response};
pub(super) use axum::routing::{get, post, put};
pub(super) use axum::{Json, Router};
pub(super) use base64::engine::general_purpose::URL_SAFE_NO_PAD;
pub(super) use base64::Engine as _;
pub(super) use chrono::{DateTime, SecondsFormat, Utc};
pub(super) use ou_auth::account_links::{hash_link_token, RESET_PASSWORD_LINK_EXPIRY_DAYS};
pub(super) use ou_auth::account_mail::{
    AccountMail, AccountMailError, AccountMailKind, PRODUCT_NAME,
};
pub(super) use ou_auth::crypto_tokens::{
    generate_backup_codes, verify_totp_code, TwoFactorRequirementAccount,
};
pub(super) use ou_auth::password_rule::password_validation_error;
pub use ou_auth::second_step::SSO_MANAGED_SIGN_IN_MESSAGE;
pub(super) use ou_auth::two_factor_wrong_codes;
pub(super) use ou_auth::HttpProtocol;
pub(super) use ou_cache::LocalCacheBackend;
pub(super) use ou_config::{should_block_private_addresses, EnvSource};
pub(super) use ou_crypto::{generate_password_salt, hash_password, timing_safe_equal};
pub(super) use ou_db_pg::enterprise_features::{
    custom_channels_are_active, custom_channels_are_available,
};
pub(super) use ou_db_pg::{
    validate_uuid, InteractionProps, PgService, PgServiceConfig, Slug, SqlxPgExecutor, UserType,
};
pub(super) use ou_notifications::custom_channel::{
    build_custom_channel_test_payload, record_custom_channel_health, send_custom_channel,
    webhook_ssrf_policy_from_process_env, CustomChannelConfig, CustomChannelPerson,
    CustomChannelReference, CustomChannelTestInput, MqttChannelConfig,
    DEFAULT_MQTT_CLIENT_ID_PREFIX, DEFAULT_MQTT_QOS, DEFAULT_MQTT_TOPIC_TEMPLATE,
};
pub(super) use ou_notifications::email_senders::{
    send_account_security_email, AccountSecurityEmail,
};
pub(super) use ou_notifications::email_service::{MailService, ProviderMailTransports};
pub(super) use ou_notifications::email_settings::{
    read_server_email_environment, SERVER_EMAIL_ENVIRONMENT_VARIABLES,
};
pub(super) use ou_notifications::email_store::PgEmailStore;
pub(super) use ou_notifications::email_templates::EmailRenderSettings;
pub(super) use ou_notifications::operator_slack::UserCreatedNotice;
pub(super) use ou_notifications::smtp_egress::EgressPolicy;
pub(super) use ou_notifications::telephony_config::{
    build_channel_verification_call, build_channel_verification_email,
    build_channel_verification_sms, build_telegram_verification_info,
};
pub(super) use ou_notifications::whatsapp_templates::build_whatsapp_verification_code;
pub(super) use ou_security::{
    RateLimitDecision, VerificationCodeRateLimit, VerificationCodeRateLimitBucket,
};
pub(super) use ou_tz::Tz;
pub(super) use ou_workers::executors::sign_in_settings_cleared::SignInSettingsClearedBy;
pub(super) use ou_workers::user_notifications::{ChannelDispatcher, NotificationAbout};
pub(super) use rand::Rng;
pub(super) use serde_json::{json, Map, Value};
pub(super) use sqlx::{PgPool, Row};
pub(super) use std::collections::{BTreeMap, HashMap, HashSet};
pub(super) use std::net::IpAddr;
pub(super) use std::str::FromStr;
pub(super) use std::sync::Arc;
pub(super) use uuid::Uuid;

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
/// `/user-webauthn/*` is owned exclusively by `ou-auth` (with full WebAuthn
/// attestation verification) and is never mounted here.
pub(crate) fn routes() -> Router<Arc<CoreDomainState>> {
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
        .route("/user-slack/test", post(test_slack_account))
        .route(
            "/user-microsoft-teams/test",
            post(test_microsoft_teams_account),
        )
        .route("/user-mattermost/test", post(test_mattermost_account))
        .route("/user-webhook/test", post(test_webhook))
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
                          ClientPeer(peer): ClientPeer,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_channel_verify(st, kind, peer, headers, qp, body).await
                    },
                ),
            )
            .route(
                &format!("{prefix}/resend-verification-code"),
                post(
                    move |State(st): State<Arc<CoreDomainState>>,
                          ClientPeer(peer): ClientPeer,
                          headers: HeaderMap,
                          Query(qp): Query<HashMap<String, String>>,
                          body: Bytes| async move {
                        handle_channel_resend(st, kind, peer, headers, qp, body).await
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
pub(super) const VERIFICATION_CODE_HASH_SCHEME: &str = "v1";

/// How long the issue time at the head of a Telegram token is, in base 36.
pub(super) const TELEGRAM_TOKEN_TIME_LENGTH: usize = 8;

/// How long the random part of a Telegram token is: 32 bytes in unpadded
/// base64url.
pub(super) const TELEGRAM_TOKEN_RANDOM_LENGTH: usize = 43;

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
pub(super) fn base36(mut value: u64) -> String {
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
pub(super) fn resend_retry_after_seconds(
    sent_at_ms: Option<i64>,
    now_ms: i64,
    cooldown_seconds: i64,
) -> i64 {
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

/// Counts one code tried, or asked for, for a notification method (Node's
/// `VerificationCodeRateLimit` middleware): per method (`itemId` as the request names it), per
/// person and per client address, before anything is read. Over a limit the request is refused
/// with the bucket's words; a counter that cannot be read lets it go on, as Node's did.
pub(super) async fn assert_within_verification_limit(
    state: &CoreDomainState,
    bucket: VerificationCodeRateLimitBucket,
    payload: &serde_json::Map<String, Value>,
    caller_id: &str,
    client_ip: &str,
) -> Result<(), DomainError> {
    let item_key =
        VerificationCodeRateLimit::resolve_item_key(payload.get("itemId").and_then(Value::as_str));
    let user_key = VerificationCodeRateLimit::resolve_user_key(Some(caller_id));
    match state
        .verification_rate_limit
        .consume(bucket, &item_key, &user_key, client_ip)
        .await
    {
        RateLimitDecision::RateLimited { .. } => Err(DomainError::TooManyRequests(
            bucket.refusal_message().to_string(),
        )),
        RateLimitDecision::Allowed | RateLimitDecision::CounterUnavailable => Ok(()),
    }
}

pub(super) async fn load_owned_member_channel(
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

pub(super) async fn handle_channel_verify(
    state: Arc<CoreDomainState>,
    kind: VerificationChannelKind,
    peer: Option<IpAddr>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let caller_id = assert_authenticated_user(&props)?;
    let address = client_ip(&state, &headers, peer);
    assert_within_verification_limit(
        &state,
        VerificationCodeRateLimitBucket::Verify,
        &payload,
        &caller_id,
        &address,
    )
    .await?;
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
pub(super) fn submitted_code(payload: &serde_json::Map<String, Value>) -> Option<String> {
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
pub(super) fn judge_attempt(
    attempt: u32,
    max_attempts: u32,
    code_matches: bool,
) -> Result<(), DomainError> {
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
pub(super) fn public_base_url_of(state: &CoreDomainState) -> String {
    let scheme = match state.config.http_protocol {
        HttpProtocol::Https => "https",
        HttpProtocol::Http => "http",
    };
    format!("{scheme}://{}", state.config.host.trim_end_matches('/'))
}

pub(super) fn build_live_mail_service(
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
    let store = Arc::new(
        PgEmailStore::new(pg_service)
            .with_enterprise_features(Arc::clone(&state.enterprise_features)),
    );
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

pub(super) fn build_live_channel_dispatcher_with_env(
    state: &CoreDomainState,
    pool: &PgPool,
    env: &EnvSource,
) -> (ChannelDispatcher, Arc<MailService>) {
    let mut env = env.clone();
    if !state.config.encryption_secret.is_empty() && env.encryption_secret().is_none() {
        env.set("ENCRYPTION_SECRET", state.config.encryption_secret.clone());
    }
    if let Some(prev) = state.config.previous_encryption_secret.as_ref() {
        if !prev.is_empty() && env.previous_encryption_secret().is_none() {
            env.set("ENCRYPTION_SECRET_PREVIOUS", prev.clone());
        }
    }
    let mut warnings = Vec::new();
    let block_private =
        should_block_private_addresses(&env, state.config.billing_enabled, &mut warnings);
    let base_url = public_base_url_of(state);
    let mail_service = build_live_mail_service(state, pool, &env, block_private, &base_url);
    let mut dispatcher = ChannelDispatcher::new(
        pool.clone(),
        Some(Arc::clone(&mail_service)),
        &env,
        state.config.billing_enabled,
        base_url,
    );
    if let Some(cache) = state.cache.clone() {
        dispatcher = dispatcher.with_cache(cache);
    }
    (dispatcher, mail_service)
}

pub(super) fn build_live_channel_dispatcher(
    state: &CoreDomainState,
    pool: &PgPool,
) -> ChannelDispatcher {
    let env = EnvSource::from_process_env().unwrap_or_default();
    build_live_channel_dispatcher_with_env(state, pool, &env).0
}

/// Dispatches the freshly issued 6-digit verification code for `channel` through
/// the live notification transports (`#14451` Finding 1) when a PostgreSQL pool is wired.
pub(super) async fn dispatch_channel_verification_code(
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
        is_sensitive: true,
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

pub(super) async fn handle_channel_resend(
    state: Arc<CoreDomainState>,
    kind: VerificationChannelKind,
    peer: Option<IpAddr>,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let caller_id = assert_authenticated_user(&props)?;
    let address = client_ip(&state, &headers, peer);
    assert_within_verification_limit(
        &state,
        VerificationCodeRateLimitBucket::Resend,
        &payload,
        &caller_id,
        &address,
    )
    .await?;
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

pub(super) async fn handle_channel_status(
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

pub(super) const WHO_MAY_TURN_CHANNELS_ON_SENTENCE: &str =
    "A Project Owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";
pub(super) const WHO_MAY_TURN_CALLS_ON_SENTENCE: &str =
    "A Project Owner, a Billing Admin or someone with Manage Billing can turn them on in Project Settings > Notifications > Notification Channels.";
pub(super) const WHO_CAN_ADD_BALANCE_SENTENCE: &str =
    "A Project Owner or someone with Manage Billing can add balance in Project Settings > Notifications > Notification Channels.";
pub(super) const WHO_CAN_ADD_TWILIO_SENTENCE: &str =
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
pub(super) async fn verification_status_json(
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{
        CoreDomainConfig, CoreStore, GlobalConfigState, GlobalConfigStore, InMemoryCoreStore,
        ProjectRecord, ProjectStore,
    };
    use ou_base_api::{AuthResolver, InMemoryAuthResolver};
    use ou_cache::LocalCacheBackend;
    use ou_db_pg::{
        find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
        UserTenantAccessPermission,
    };

    type TestResult = Result<(), Box<dyn std::error::Error>>;

    fn channel(
        kind: VerificationChannelKind,
        project_id: &str,
        address: &str,
        verified: bool,
    ) -> NotificationChannelRecord {
        NotificationChannelRecord {
            id: Uuid::new_v4().to_string(),
            project_id: project_id.to_string(),
            user_id: Uuid::new_v4().to_string(),
            kind,
            address: address.to_string(),
            is_verified: verified,
            verification_code_digest: None,
            verification_code_sent_at_ms: None,
            verification_code_expires_at_ms: None,
            verification_failed_attempts: 0,
            is_added_by_admin: false,
            last_send_error: None,
            referenced_by_rules_count: 0,
        }
    }

    #[tokio::test]
    async fn coverage_push_cannot_send_reasons_and_dispatcher() -> TestResult {
        let pid = Uuid::new_v4().to_string();
        let store = Arc::new(InMemoryCoreStore::new());
        let auth: Arc<dyn AuthResolver> = Arc::new(InMemoryAuthResolver::new("u-mod-key"));
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                billing_enabled: true,
                encryption_secret: "enc-sec-0123456789".to_string(),
                previous_encryption_secret: Some("prev-sec-0123456789".to_string()),
                ..CoreDomainConfig::default()
            },
            Arc::clone(&auth),
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );

        // Verified & Email -> None; missing project -> Project not found
        assert!(compute_cannot_send_reason(
            &state,
            &channel(VerificationChannelKind::Sms, &pid, "+15551234567", true)
        )
        .await?
        .is_none());
        assert!(compute_cannot_send_reason(
            &state,
            &channel(VerificationChannelKind::Email, &pid, "a@b.test", false)
        )
        .await?
        .is_none());
        assert_eq!(
            compute_cannot_send_reason(
                &state,
                &channel(VerificationChannelKind::Sms, &pid, "+15551234567", false)
            )
            .await?
            .as_deref(),
            Some("Project not found")
        );

        // Project with all channels off
        let mut proj = ProjectRecord::new(&pid, "Acme");
        proj.enable_sms_notifications = false;
        proj.enable_call_notifications = false;
        proj.enable_whatsapp_notifications = false;
        proj.sms_or_call_balance_cents = 50;
        proj.project_twilio_can_send_sms = false;
        proj.project_twilio_can_send_call = false;
        store.upsert_project(proj.clone()).await?;
        for kind in [
            VerificationChannelKind::Sms,
            VerificationChannelKind::Call,
            VerificationChannelKind::WhatsApp,
            VerificationChannelKind::IncomingCallNumber,
        ] {
            let reason =
                compute_cannot_send_reason(&state, &channel(kind, &pid, "+15551234567", false))
                    .await?;
            assert!(reason.is_some());
        }

        // Turn channels on, balance low (50 <= 100) -> low balance reasons
        proj.enable_sms_notifications = true;
        proj.enable_call_notifications = true;
        proj.enable_whatsapp_notifications = true;
        store.upsert_project(proj.clone()).await?;
        for kind in [
            VerificationChannelKind::Sms,
            VerificationChannelKind::Call,
            VerificationChannelKind::WhatsApp,
            VerificationChannelKind::IncomingCallNumber,
        ] {
            let reason =
                compute_cannot_send_reason(&state, &channel(kind, &pid, "+15551234567", false))
                    .await?;
            assert!(reason.is_some_and(|r| r.contains("balance")));
        }

        // Raise balance above 100, Twilio not configured -> no Twilio reasons (WhatsApp -> None)
        store
            .set_global_config(GlobalConfigState {
                twilio_configured: false,
                ..GlobalConfigState::default()
            })
            .await?;
        proj.sms_or_call_balance_cents = 500;
        store.upsert_project(proj.clone()).await?;
        for kind in [
            VerificationChannelKind::Sms,
            VerificationChannelKind::Call,
            VerificationChannelKind::IncomingCallNumber,
        ] {
            let reason =
                compute_cannot_send_reason(&state, &channel(kind, &pid, "+15551234567", false))
                    .await?;
            assert!(reason.is_some_and(|r| r.contains("Twilio")));
        }
        assert!(compute_cannot_send_reason(
            &state,
            &channel(
                VerificationChannelKind::WhatsApp,
                &pid,
                "+15551234567",
                false
            )
        )
        .await?
        .is_none());

        // Configure global Twilio -> all return None
        store
            .set_global_config(GlobalConfigState {
                twilio_configured: true,
                ..GlobalConfigState::default()
            })
            .await?;
        for kind in [
            VerificationChannelKind::Sms,
            VerificationChannelKind::Call,
            VerificationChannelKind::IncomingCallNumber,
        ] {
            assert!(compute_cannot_send_reason(
                &state,
                &channel(kind, &pid, "+15551234567", false)
            )
            .await?
            .is_none());
        }

        // dispatch_channel_verification_code without PG returns early; with PG dispatches all 5 kinds!
        dispatch_channel_verification_code(
            &state,
            &channel(VerificationChannelKind::Email, &pid, "a@b.test", false),
            "123456",
        )
        .await;
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let mut pg_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig {
                encryption_secret: "enc-sec-0123456789".to_string(),
                previous_encryption_secret: Some("prev-sec-0123456789".to_string()),
                ..CoreDomainConfig::default()
            },
            auth,
            Arc::new(PgCoreStore::new(pool)) as Arc<dyn CoreStore>,
        );
        pg_state.cache = Some(Arc::new(LocalCacheBackend::new(64)));
        // Empty destination returns early
        dispatch_channel_verification_code(
            &pg_state,
            &channel(VerificationChannelKind::Email, &pid, "  ", false),
            "123456",
        )
        .await;
        // All 4 channel dispatch match arms (gracefully log warning when no SMTP/Twilio configured)
        for (kind, dest) in [
            (VerificationChannelKind::Email, "ops@acme.test"),
            (VerificationChannelKind::Sms, "+15551234567"),
            (VerificationChannelKind::Call, "+15551234567"),
            (VerificationChannelKind::WhatsApp, "+15551234567"),
        ] {
            dispatch_channel_verification_code(
                &pg_state,
                &channel(kind, &pid, dest, false),
                "654321",
            )
            .await;
        }
        Ok(())
    }

    /// Every member of a project reads its SMS, call and WhatsApp logs (#16926).
    #[tokio::test]
    async fn a_viewer_finds_no_code_that_was_sent_again_in_the_logs() -> TestResult {
        let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let (project, user) = (Uuid::new_v4(), Uuid::new_v4());
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "enableSmsNotifications",
                   "enableCallNotifications", "enableWhatsAppNotifications")
               VALUES ($1, 1, 'Acme', 'acme', TRUE, TRUE, TRUE)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "email", "slug")
               VALUES ($1, 1, 'Maya', 'maya@example.com', 'maya')"#,
        )
        .bind(user)
        .execute(&pool)
        .await?;
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("u-mod-key")) as Arc<dyn AuthResolver>,
            Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>,
        );
        for kind in [
            VerificationChannelKind::Sms,
            VerificationChannelKind::IncomingCallNumber,
            VerificationChannelKind::Call,
            VerificationChannelKind::WhatsApp,
        ] {
            let number = NotificationChannelRecord {
                user_id: user.to_string(),
                ..channel(kind, &project.to_string(), "+15551234567", false)
            };
            dispatch_channel_verification_code(&state, &number, "654321").await;
        }

        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool, None)),
            PgServiceConfig::default(),
        );
        let mut viewer = InteractionProps::for_user(user.to_string(), Some(project.to_string()));
        viewer.user_tenant_access_permission.insert(
            project.to_string(),
            UserTenantAccessPermission {
                is_sso_sign_in_awaited: false,
                permissions: vec![UserPermission::allow("Viewer")],
            },
        );
        for (table, column, messages) in [
            ("SmsLog", "smsText", 2),
            ("CallLog", "callData", 1),
            ("WhatsAppLog", "messageText", 1),
        ] {
            let read = service
                .find_by(
                    find_table(table).ok_or(table)?,
                    Map::from_iter([("projectId".to_string(), json!(project))]),
                    Some(&Map::from_iter([(column.to_string(), json!(true))])),
                    None,
                    0,
                    10,
                    &viewer,
                    false,
                )
                .await?;
            assert_eq!(read.rows.len(), messages, "{table}");
            for row in &read.rows {
                let text = row.get(column).ok_or(column)?.to_string();
                assert!(
                    text.contains("is sensitive and is not logged"),
                    "{table}: {text}"
                );
                assert!(
                    !text.contains(|c: char| c.is_ascii_digit()),
                    "{table}: {text}"
                );
            }
        }
        Ok(())
    }
}
