//! 2FA handlers, notification settings, admin methods, and custom channels.

use super::*;

// ============================================================================
// 2FA Handlers (TOTP, Backup Codes, WebAuthn)
// ============================================================================

/// The code of an authenticator app being set up, which verifies it (Node's
/// `UserTotpAuthAPI` `POST /user-totp-auth/validate`): the app named by its
/// `id`, from its owner's session, on an account whose sign-in single
/// sign-on does not manage, once the session confirmed it's them. It mints
/// the account's backup codes when it has none, and shows them this once.
/// Two-factor authentication is turned on apart, as in Node.
pub(super) async fn validate_totp(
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

pub(super) fn assert_backup_code_session(props: &InteractionProps) -> Result<String, DomainError> {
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

pub(super) async fn generate_user_backup_codes(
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

pub(super) async fn backup_codes_status(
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

// ============================================================================
// Notification Settings, Admin Methods, Custom Channels
// ============================================================================

pub(super) async fn reduce_routine_emails(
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

pub(super) const ADMIN_METHOD_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ReadProjectUserNotificationRule",
];

pub(super) const ADMIN_METHOD_MANAGE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ManageProjectUserNotificationMethod",
];

pub(super) async fn allow_unverified_admin_phone_for_server(state: &CoreDomainState) -> bool {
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

pub(super) async fn admin_list_notification_methods(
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
pub(super) fn admin_method_view(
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
pub(super) const IDENTIFIER_MASK: &str = "\u{2022}\u{2022}\u{2022}";

/// Node's `maskIdentifier` for an email address (first character of the
/// local part and the domain) or a phone number (country code and the last
/// four digits); anything shorter or malformed shows less, never more.
pub(super) fn mask_identifier(value: &str, is_email: bool) -> String {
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
pub(super) fn mask_handle(handle: &str) -> String {
    let (at, body) = match handle.strip_prefix('@') {
        Some(body) => ("@", body),
        None => ("", handle),
    };
    let start: String = body.chars().take(2).collect();
    format!("{at}{start}{IDENTIFIER_MASK}")
}

pub(super) async fn admin_add_notification_method(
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

pub(super) async fn admin_notification_method_deletion_impact(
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

pub(super) async fn admin_resend_notification_method_code(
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

pub(super) async fn admin_update_notification_method(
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

pub(super) async fn admin_delete_notification_method(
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
/// Custom channels belong to the server, not to a project. None while the
/// Enterprise license leaves the feature off: nothing reaches a channel then.
pub(super) async fn custom_channel_available(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_authenticated_user(&props)?;
    if !custom_channels_are_active(state.enterprise_features.as_ref()) {
        return Ok(Json(json!({ "channels": [] })));
    }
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

/// Refuses a custom channel's test send while custom channels may not be used: an Enterprise
/// feature, refused saying so without a license for it - on the Community Edition that it is an
/// Enterprise Edition feature, on an Enterprise server that it needs a license that includes it
/// (`402`, Node's `CustomChannelEdition.assertAvailable`). Asked once who is asking is settled,
/// before anything is read or sent.
pub(super) fn assert_custom_channels_available(state: &CoreDomainState) -> Result<(), DomainError> {
    custom_channels_are_available(state.enterprise_features.as_ref())
        .map_err(|refusal| DomainError::PaymentRequired(refusal.message().to_string()))
}

/// What a person's test of a custom channel names no channel with (`readTestChannelId`).
pub const CHOOSE_A_CUSTOM_CHANNEL_MESSAGE: &str = "Choose a custom channel to test.";

/// What a test of a channel deleted since the page was opened is refused with.
pub const CUSTOM_CHANNEL_GONE_MESSAGE: &str = "This custom channel no longer exists.";

/// What a test of a channel a master admin turned off is refused with: `"<name> is turned off."`.
pub(super) fn custom_channel_turned_off_message(name: Option<&str>) -> String {
    let name = name.filter(|name| !name.trim().is_empty());
    format!("{} is turned off.", name.unwrap_or("This custom channel"))
}

/// The project a test to oneself is sent in, as a real page would be (Node's
/// `TestSendAccess.assertSenderIsMemberOf`): one its sender is still a member of. One they
/// are not in, or none, is refused like another project's data.
pub(super) fn assert_sender_is_member_of(
    props: &InteractionProps,
    project_id: Option<Uuid>,
) -> Result<Uuid, DomainError> {
    let is_member = |project: &Uuid| {
        let member_of = props.user_global_access_permission.as_ref();
        member_of.is_some_and(|access| {
            access
                .project_ids
                .iter()
                .any(|id| id.eq_ignore_ascii_case(&project.to_string()))
        })
    };
    project_id
        .filter(is_member)
        .ok_or_else(|| DomainError::NotAuthorized(NOT_AUTHORIZED_FOR_PROJECT_MESSAGE.to_string()))
}

/// `POST /api/custom-notification-channel/test` (Node's `CustomNotificationChannelAPI`): a test
/// a person sends to themselves through a channel that is on, in a project they are a member of,
/// to see a page reach them. Asked in Node's order: a person, with a credential that may write
/// (`TestSendAccess.assertMaySendTestToSelf`); the Enterprise feature; the channel, which must
/// still exist and be on; then their membership of the project the body names.
pub(super) async fn custom_channel_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    assert_custom_channels_available(&state)?;
    let body_id = |key: &str| {
        let id = payload.get(key).and_then(Value::as_str).map(str::trim);
        id.and_then(|id| Uuid::parse_str(id).ok())
    };
    let cid = body_id("customNotificationChannelId")
        .ok_or_else(|| DomainError::BadData(CHOOSE_A_CUSTOM_CHANNEL_MESSAGE.to_string()))?;

    if let Some(pool) = state.store.pg_pool() {
        let row = sqlx::query(
            r#"SELECT "name", "webhookUrl", "secret", "transport", "deliveryHealth",
                      "mqttBrokerUrl", "mqttTopicTemplate", "mqttQos", "mqttRetain",
                      "mqttClientIdPrefix", "mqttUsername", "mqttPassword",
                      "mqttCaCertPem", "mqttClientCertPem", "mqttClientKeyPem",
                      COALESCE("isEnabled", false) AS "isEnabled"
               FROM "CustomNotificationChannel"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(cid)
        .fetch_optional(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let Some(row) = row else {
            return Err(DomainError::BadData(
                CUSTOM_CHANNEL_GONE_MESSAGE.to_string(),
            ));
        };
        if !row.try_get::<bool, _>("isEnabled").unwrap_or(false) {
            let name: Option<String> = row.try_get("name").ok().flatten();
            return Err(DomainError::BadData(custom_channel_turned_off_message(
                name.as_deref(),
            )));
        }
        let project = assert_sender_is_member_of(&props, body_id("projectId"))?;
        let project_id = project.to_string();
        let channel_cfg = custom_channel_config_from_row(&state, cid, &row);
        let project_label = sqlx::query_scalar::<_, String>(
            r#"SELECT "name" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project)
        .fetch_optional(pool)
        .await
        .ok()
        .flatten()
        .unwrap_or_default();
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
        // `sendTestAnswer`: what the Notification Methods page shows.
        return Ok(Json(json!({
            "ok": outcome.delivered,
            "responseStatusCode": outcome.status_code.filter(|code| *code != 0),
            "statusMessage": outcome.status_message,
        })));
    }

    // A server without its records sends nothing: the test is only checked.
    assert_sender_is_member_of(&props, body_id("projectId"))?;
    Ok(Json(json!({
        "ok": true,
        "responseStatusCode": Value::Null,
        "statusMessage": "",
    })))
}

pub(super) async fn custom_channel_instance_test(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    assert_custom_channels_available(&state)?;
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

pub(super) fn custom_channel_config_from_row(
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
    // The address, the secrets and the certificates are kept encrypted at rest.
    let read = |column: &str| {
        row.try_get::<Option<String>, _>(column)
            .ok()
            .flatten()
            .and_then(|stored| state.config.read_stored_value(&stored))
    };
    let webhook_url = read("webhookUrl");
    let secret = read("secret");
    let delivery_health: Option<Value> = row.try_get("deliveryHealth").ok().flatten();
    let mqtt = if transport.trim().eq_ignore_ascii_case("mqtt") {
        read("mqttBrokerUrl")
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
                MqttChannelConfig {
                    broker_url,
                    topic_template,
                    qos,
                    retain,
                    client_id_prefix,
                    username: row.try_get("mqttUsername").ok().flatten(),
                    password: read("mqttPassword"),
                    ca_cert_pem: read("mqttCaCertPem"),
                    client_cert_pem: read("mqttClientCertPem"),
                    client_key_pem: read("mqttClientKeyPem"),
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

pub(super) async fn load_custom_channel_person(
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

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::pg_store::PgCoreStore;
    use crate::state::{CoreDomainConfig, UserRecord};
    use crate::{CoreStore, UserStore};
    use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};

    #[tokio::test]
    async fn two_factor_backup_codes_and_custom_channel_person_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let uid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "name", "email", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'Alice Sec', 'alice-sec@example.test', $2, NOW(), NOW(), 1)"#,
        )
        .bind(uid)
        .bind(format!("as-{}", uid.simple()))
        .execute(&pool)
        .await?;

        // load_custom_channel_person: found user, missing user, invalid UUID, None
        let found = load_custom_channel_person(&pool, Some(&uid.to_string())).await;
        assert_eq!(found.name, "Alice Sec");
        assert_eq!(found.email, "alice-sec@example.test");
        let missing = load_custom_channel_person(&pool, Some(&Uuid::new_v4().to_string())).await;
        assert!(missing.email.is_empty());
        let bad = load_custom_channel_person(&pool, Some("not-a-uuid")).await;
        assert_eq!(bad.id, "not-a-uuid");
        let none_p = load_custom_channel_person(&pool, None).await;
        assert!(none_p.id.is_empty());

        // PgCoreStore backed generate_user_backup_codes: create (0 replaced) + regenerate (all used -> >0 replaced) -> hits security email path!
        let store = Arc::new(PgCoreStore::new(pool));
        let mut u = UserRecord::new(uid.to_string(), "alice-sec@example.test", "Alice Sec");
        u.enable_two_factor_auth = true;
        store.upsert_user(u).await?;
        let auth = Arc::new(InMemoryAuthResolver::new("sec-test-secret"));
        let session_id = Uuid::new_v4().to_string();
        let tok = auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.to_string(),
            session_id: Some(session_id),
            is_master_admin: false,
            exp: Some((chrono::Utc::now() + chrono::Duration::hours(1)).timestamp()),
        })?;
        let store_dyn: Arc<dyn CoreStore> = Arc::clone(&store) as _;
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth,
            store_dyn,
        ));
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {tok}").parse()?,
        );
        // 1. Initial creation (replaced_code_count == 0)
        let r1 = generate_user_backup_codes(
            State(Arc::clone(&state)),
            headers.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(r1.status(), StatusCode::OK);
        // 2. Mark existing codes used (backup_code_hashes empty, total_count > 0) so regeneration runs without reauth and hits Regenerated email branch
        if let Some(mut u2) = store.get_user(&uid.to_string()).await? {
            u2.backup_code_hashes.clear();
            u2.backup_codes_total_count = 10;
            store.upsert_user(u2).await?;
        }
        let r2 = generate_user_backup_codes(State(state), headers, Query(HashMap::new())).await?;
        assert_eq!(r2.status(), StatusCode::OK);
        Ok(())
    }
}
