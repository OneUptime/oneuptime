//! 2FA handlers, notification settings, admin methods, and custom channels.

use super::*;
use crate::account_emails::change_account_and_tell;
use ou_auth::authenticator_codes::{use_authenticator_code, EnteredCode, USED_CODE_MESSAGE};
use ou_db_pg::{find_table, AuditEvent, DeleteBy, UpdateBy};
use ou_notifications::email_templates::{EmailEnvelope, SafeHtml};
use ou_notifications::owed_emails::OwedEmail;
use ou_notifications::paging_methods::Reachability;
use ou_workers::user_notifications::DeliveryChannel;

// ============================================================================
// 2FA Handlers (TOTP, Backup Codes, WebAuthn)
// ============================================================================

/// The code of an authenticator app being set up, which verifies it (Node's
/// `UserTotpAuthAPI` `POST /user-totp-auth/validate`): the app named by its
/// `id`, from its owner's session, on an account whose sign-in single
/// sign-on does not manage, once the session confirmed it's them. It mints
/// the account's backup codes when it has none, or with its first second
/// step, and shows them this once. Two-factor authentication is turned on
/// apart, as in Node.
pub(super) async fn validate_totp(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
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
    let (user, app) = state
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
    let (used, now) = (state.challenges.as_ref(), state.clock.now_ms() / 1_000);
    let entered = use_authenticator_code(used, &app.id, &app.secret, code, now).await;
    let refusal = match entered.map_err(reauthentication::unavailable)? {
        EnteredCode::Right => None,
        EnteredCode::Wrong => Some(INVALID_TOTP_CODE_MESSAGE),
        EnteredCode::Used => Some(USED_CODE_MESSAGE),
    };
    if let Some(refusal) = refusal {
        return Err(DomainError::BadData(refusal.to_string()));
    }
    // Codes that are there stay: they are on a list the person printed. Those from before the
    // account's first second step end: whoever made them knew the password alone, and they would
    // sign in past the new app.
    let is_first_step = verified_two_factor_method_count(&user) == 0;
    let generated = if is_first_step || user.backup_code_hashes.is_empty() {
        generate_backup_codes(&user.id, &state.config.encryption_secret)
    } else {
        Vec::new()
    };
    let (backup_codes, hashes): (Vec<String>, Vec<String>) = generated.into_iter().unzip();
    let confirmed = AccountChange::AuthenticatorConfirmed {
        app_id: &app.id,
        first_codes: BackupCodeSet {
            hashes: &hashes,
            made_at_ms: state.now_ms(),
        },
    };
    let origin = state.request_origins.read(&headers, peer);
    let count = backup_codes.len();
    let told = (count > 0).then_some(AccountSecurityEvent::BackupCodesCreated { count });
    if !change_account_and_tell(&state, &user, confirmed, (told, Some(&origin))).await? {
        return Err(DomainError::BadData(
            TOTP_AUTH_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    Ok(Json(json!({ "backupCodes": backup_codes })))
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
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let uid = assert_backup_code_session(&props)?;
    let user = require_user(&state, &uid).await?;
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
    let (plain_codes, hashes): (Vec<String>, Vec<String>) = generated.into_iter().unzip();
    let codes = AccountChange::BackupCodes(BackupCodeSet {
        hashes: &hashes,
        made_at_ms: state.now_ms(),
    });
    let count = plain_codes.len();
    let origin = state.request_origins.read(&headers, peer);
    let told = Some(AccountSecurityEvent::BackupCodesReplaced { count });
    if !change_account_and_tell(&state, &user, codes, (told, Some(&origin))).await? {
        return Err(user_not_found());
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
    assert_credential_can_write(&props)?;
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

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AdminMethodKind {
    Email,
    Sms,
    Call,
    WhatsApp,
    Push,
    Telegram,
    Slack,
    MicrosoftTeams,
    Mattermost,
    Webhook,
    IncomingCallNumber,
}

struct AdminMethodMeta {
    label: &'static str,
    table: &'static str,
    rule_fk: Option<&'static str>,
    verifiable: Option<VerificationChannelKind>,
    address_col: Option<&'static str>,
    exists_sql: &'static str,
    soft_delete_sql: &'static str,
    rule_delete_sql: Option<&'static str>,
}

macro_rules! admin_meta {
    ($label:literal, $tbl:literal, $fk:literal, $ver:ident, $addr:literal) => {
        AdminMethodMeta {
            label: $label,
            table: $tbl,
            rule_fk: Some($fk),
            verifiable: Some(VerificationChannelKind::$ver),
            address_col: Some($addr),
            exists_sql: concat!(r#"SELECT EXISTS(SELECT 1 FROM ""#, $tbl, r#"" WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL)"#),
            soft_delete_sql: concat!(r#"UPDATE ""#, $tbl, r#"" SET "deletedAt" = now() WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#),
            rule_delete_sql: Some(concat!(r#"UPDATE "UserNotificationRule" SET "deletedAt" = now() WHERE "projectId" = $1 AND "userId" = $2 AND ""#, $fk, r#"" = $3 AND "deletedAt" IS NULL"#)),
        }
    };
    ($label:literal, $tbl:literal, $fk:literal) => {
        AdminMethodMeta {
            label: $label,
            table: $tbl,
            rule_fk: Some($fk),
            verifiable: None,
            address_col: None,
            exists_sql: concat!(r#"SELECT EXISTS(SELECT 1 FROM ""#, $tbl, r#"" WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL)"#),
            soft_delete_sql: concat!(r#"UPDATE ""#, $tbl, r#"" SET "deletedAt" = now() WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#),
            rule_delete_sql: Some(concat!(r#"UPDATE "UserNotificationRule" SET "deletedAt" = now() WHERE "projectId" = $1 AND "userId" = $2 AND ""#, $fk, r#"" = $3 AND "deletedAt" IS NULL"#)),
        }
    };
}

impl AdminMethodKind {
    fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "email" | "user-email" => Some(Self::Email),
            "sms" | "user-sms" => Some(Self::Sms),
            "call" | "user-call" => Some(Self::Call),
            "whatsapp" | "user-whatsapp" => Some(Self::WhatsApp),
            "push" | "user-push" => Some(Self::Push),
            "telegram" | "user-telegram" => Some(Self::Telegram),
            "slack" | "user-slack" => Some(Self::Slack),
            "microsoft teams" | "microsoftteams" | "microsoft-teams" | "user-microsoft-teams" => {
                Some(Self::MicrosoftTeams)
            }
            "mattermost" | "user-mattermost" => Some(Self::Mattermost),
            "webhook" | "user-webhook" => Some(Self::Webhook),
            "incoming-call-number" | "user-incoming-call-number" => Some(Self::IncomingCallNumber),
            _ => None,
        }
    }

    const fn meta(self) -> &'static AdminMethodMeta {
        const TABLE: &[AdminMethodMeta] = &[
            admin_meta!("Email", "UserEmail", "userEmailId", Email, "email"),
            admin_meta!("SMS", "UserSMS", "userSmsId", Sms, "phone"),
            admin_meta!("Call", "UserCall", "userCallId", Call, "phone"),
            admin_meta!(
                "WhatsApp",
                "UserWhatsApp",
                "userWhatsAppId",
                WhatsApp,
                "phone"
            ),
            admin_meta!("Push", "UserPush", "userPushId"),
            admin_meta!("Telegram", "UserTelegram", "userTelegramId"),
            admin_meta!("Slack", "UserSlack", "userSlackId"),
            admin_meta!(
                "Microsoft Teams",
                "UserMicrosoftTeams",
                "userMicrosoftTeamsId"
            ),
            admin_meta!("Mattermost", "UserMattermost", "userMattermostId"),
            admin_meta!("Webhook", "UserWebhook", "userWebhookId"),
            AdminMethodMeta {
                label: "IncomingCallNumber",
                table: "UserIncomingCallNumber",
                rule_fk: None,
                verifiable: Some(VerificationChannelKind::IncomingCallNumber),
                address_col: None,
                exists_sql: r#"SELECT EXISTS(SELECT 1 FROM "UserIncomingCallNumber" WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL)"#,
                soft_delete_sql: r#"UPDATE "UserIncomingCallNumber" SET "deletedAt" = now() WHERE "_id" = $1 AND "projectId" = $2 AND "userId" = $3 AND "deletedAt" IS NULL"#,
                rule_delete_sql: None,
            },
        ];
        &TABLE[self as usize]
    }

    const fn is_admin_addable(self) -> bool {
        matches!(self, Self::Email | Self::Sms | Self::Call | Self::WhatsApp)
    }
}

const LIST_EXTRA_ADMIN_METHODS_SQL: &str = r#"
    SELECT 'Push' AS "methodType", "_id", COALESCE("deviceName", '') AS "ident", COALESCE("isVerified", false) AS "isVerified", "createdAt"
      FROM "UserPush" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    UNION ALL
    SELECT 'Telegram', "_id", COALESCE("telegramUserHandle", ''), COALESCE("isVerified", false), "createdAt"
      FROM "UserTelegram" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    UNION ALL
    SELECT 'Slack', "_id", COALESCE("slackUserName", ''), COALESCE("isVerified", false), "createdAt"
      FROM "UserSlack" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    UNION ALL
    SELECT 'Microsoft Teams', "_id", COALESCE("microsoftTeamsUserName", ''), COALESCE("isVerified", false), "createdAt"
      FROM "UserMicrosoftTeams" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    UNION ALL
    SELECT 'Mattermost', "_id", COALESCE("mattermostUserName", ''), COALESCE("isVerified", false), "createdAt"
      FROM "UserMattermost" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    UNION ALL
    SELECT 'Webhook', "_id", COALESCE("name", ''), true, "createdAt"
      FROM "UserWebhook" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
    ORDER BY "createdAt" ASC
"#;

const TARGET_NOT_PROJECT_MEMBER_MESSAGE: &str =
    "This user is not a member of this project, so their notification methods cannot be managed here.";
const ADMIN_ADDABLE_ONLY_MESSAGE: &str = "A Project Admin can only add Email, SMS, Call and WhatsApp notification methods for another user. Push, Telegram, Slack, Microsoft Teams, Mattermost and webhook methods have to be added by the person who owns the device or account.";
const ADMIN_UPDATABLE_ONLY_MESSAGE: &str = "A Project Admin can only update Email, SMS, Call and WhatsApp notification methods for another user.";

async fn authorize_admin_method_manage(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    payload: Option<Map<String, Value>>,
    permission_message: &str,
) -> Result<(InteractionProps, String), DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, payload).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        permission_message,
    )?;
    Ok((props, project_id))
}

/// The project and the user of a request that reads about `user_id`'s methods, which they may
/// make themselves, and otherwise who holds one of `permissions`.
async fn authorize_method_read(
    state: &CoreDomainState,
    headers: &HeaderMap,
    qp: HashMap<String, String>,
    user_id: &str,
    permissions: &[&str],
    permission_message: &str,
) -> Result<(String, String), DomainError> {
    let props = authenticate(state, headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_member(&props, &project_id)?;
    let target_uid = parse_uuid(user_id, "Invalid user ID.")?;
    let is_self = props
        .user_id
        .as_deref()
        .is_some_and(|uid| uid.eq_ignore_ascii_case(&target_uid));
    if !is_self {
        assert_permitted_in_project(&props, &project_id, permissions, permission_message)?;
    }
    Ok((project_id, target_uid))
}

/// Tells the audit log of an administrator's change to somebody's notification method
/// (`UserNotificationMethodAdminService.writeAuditLog`), where a changed method is the old one
/// deleted and a new one created. What is gone is told by three facts, never by its address: the
/// administrator may not have seen that, and everybody who reads the audit log would.
async fn emit_admin_method_audit_log(
    state: &CoreDomainState,
    notice: &AdminMethodOwnerNotice<'_>,
    props: &InteractionProps,
) {
    let Some(emitter) = state.records.as_ref().and_then(|r| r.audit_emitter()) else {
        return;
    };
    let (actor_type, actor_id) = props.actor_attribution();
    let event = |operation: &str| AuditEvent {
        table_name: notice.meta.table.to_string(),
        operation: operation.to_string(),
        record_id: notice.record_id.to_string(),
        tenant_id: Some(notice.project_id.to_string()),
        user_id: props.user_id.clone(),
        actor_type: actor_type.to_string(),
        actor_id: actor_id.clone(),
        api_key_name: props.api_key_name.clone(),
        mcp_client_name: props.mcp_client_name.clone(),
        workflow_name: props.workflow_name.clone(),
        workflow_run_as_audit: props.workflow_run_as_audit.clone(),
    };
    if let Some(was_verified) = notice.removed_was_verified {
        let mut facts = Map::new();
        facts.insert("_id".to_string(), json!(notice.record_id));
        facts.insert("projectId".to_string(), json!(notice.project_id));
        facts.insert("userId".to_string(), json!(notice.target_uid));
        facts.insert("isVerified".to_string(), json!(was_verified));
        emitter.record_delete(event("delete"), facts).await;
    }
    if notice.action != "delete" {
        emitter.emit_audit(event("create")).await;
    }
}

struct AdminMethodOwnerNotice<'a> {
    meta: &'a AdminMethodMeta,
    action: &'a str,
    record_id: &'a str,
    actor_uid: Option<&'a str>,
    target_uid: &'a str,
    project_id: &'a str,
    masked_identifier: &'a str,
    replaced_masked_identifier: Option<&'a str>,
    /// Of a method that is gone or changed: whether it was verified.
    removed_was_verified: Option<bool>,
    is_usable_unverified: bool,
}

/// Whom an admin's change of a notification method is told to, and in whose name. It is read
/// before the change, which is not made without: nobody would hear of it.
struct ToldOwner {
    mail: Arc<MailService>,
    email: String,
    actor: String,
    project: String,
}

/// `None` for an admin's change of their own method, and for somebody without an address.
async fn owner_to_tell(
    state: &CoreDomainState,
    actor_uid: Option<&str>,
    target_uid: &str,
    project_id: &str,
) -> Result<Option<ToldOwner>, DomainError> {
    if actor_uid.is_some_and(|actor| actor.eq_ignore_ascii_case(target_uid)) {
        return Ok(None);
    }
    let mail: Option<Arc<MailService>> = state.mail.clone().or_else(|| {
        state.store.pg_pool().map(|pool| {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let home = public_base_url_of(state);
            build_live_mail_service(state, pool, &env, &home)
        })
    });
    let Some(mail) = mail else {
        return Ok(None);
    };
    let owner = state.store.get_user(target_uid).await?;
    let email = owner.map(|owner| owner.email.trim().to_string());
    let Some(email) = email.filter(|email| !email.is_empty()) else {
        return Ok(None);
    };
    let actor = match actor_uid {
        Some(actor_id) => match state.store.get_user(actor_id).await? {
            Some(actor) => {
                let name = if actor.name.trim().is_empty() {
                    "A Project Admin"
                } else {
                    actor.name.trim()
                };
                let id_or_email = if actor.email.trim().is_empty() {
                    actor_id
                } else {
                    actor.email.trim()
                };
                format!("{name} ({id_or_email})")
            }
            None => format!("A Project Admin ({actor_id})"),
        },
        None => "A Project Admin".to_string(),
    };
    let project = state.store.get_project(project_id).await?;
    let project = project
        .map(|project| project.name)
        .filter(|name| !name.trim().is_empty())
        .unwrap_or_else(|| "your project".to_string());
    Ok(Some(ToldOwner {
        mail,
        email,
        actor,
        project,
    }))
}

/// What tells `owner` of an admin's change to one of their notification methods.
fn admin_method_email(
    state: &CoreDomainState,
    owner: &ToldOwner,
    notice: &AdminMethodOwnerNotice<'_>,
) -> OwedEmail {
    let is_add = notice.action == "create";
    let is_replace = notice.replaced_masked_identifier.is_some();
    let subject = if is_replace {
        "A notification method on your account was updated"
    } else if is_add {
        "A notification method was added to your account"
    } else {
        "A notification method was removed from your account"
    };
    let consequence = if is_add || is_replace {
        if notice.is_usable_unverified {
            "Because your organization allows paging administrator-added phone numbers before verification, it can receive on-call notifications immediately while labeled unverified. Verify it with a code or remove it from your notification methods if you were not expecting this, and tell your Project Owners."
        } else {
            "It cannot be used to notify you until you verify it, and only you can do that — a verification code has been sent to the address or device itself. If you were not expecting this, do not verify it, remove it from your notification methods, and tell your Project Owners."
        }
    } else {
        "Any notification rules that used it were removed with it, so you may no longer be paged the way you were. Check your notification methods and rules now, and tell your Project Owners if you were not expecting this."
    };
    let body_html = if let Some(old_masked) = notice.replaced_masked_identifier {
        SafeHtml::new()
            .text(&owner.actor)
            .lit(" updated your ")
            .text(notice.meta.label)
            .lit(" notification method from (")
            .text(old_masked)
            .lit(") to (")
            .text(notice.masked_identifier)
            .lit(") in ")
            .text(&owner.project)
            .lit(".<br/><br/>")
            .lit(consequence)
    } else {
        let (verb, prep) = if is_add {
            ("added", "to")
        } else {
            ("removed", "from")
        };
        SafeHtml::new()
            .text(&owner.actor)
            .lit(" ")
            .lit(verb)
            .lit(" a ")
            .text(notice.meta.label)
            .lit(" notification method (")
            .text(notice.masked_identifier)
            .lit(") ")
            .lit(prep)
            .lit(" your account in ")
            .text(&owner.project)
            .lit(".<br/><br/>")
            .lit(consequence)
    };
    let settings_link = format!(
        "{}/dashboard/{}/user-settings/notification-methods",
        public_base_url_of(state),
        notice.project_id
    );
    let message = body_html
        .lit("<br/><br/>")
        .link(&settings_link, "Review your notification methods");
    let envelope = EmailEnvelope::simple_message(subject, &message);
    OwedEmail {
        project_id: Some(notice.project_id.to_string()),
        user_id: Some(notice.target_uid.to_string()),
        ..OwedEmail::new(&owner.email, envelope)
    }
}

/// Records a method an admin added or changed, and tells `owner`: only now is it known that its
/// code went out, without which there is no change.
async fn record_admin_method_change(
    state: &CoreDomainState,
    notice: AdminMethodOwnerNotice<'_>,
    props: &InteractionProps,
    owner: Option<&ToldOwner>,
) {
    if let Some(methods) = &state.paging_methods {
        methods.clear_readiness_cache(Some(notice.project_id));
    }
    emit_admin_method_audit_log(state, &notice, props).await;
    if let Some(owner) = owner {
        let email = admin_method_email(state, owner, &notice);
        owner.mail.send_or_owe(&email).await;
    }
}

type ExtraAdminMethodRow = (String, Uuid, String, bool, Option<DateTime<Utc>>);

/// Lists the 6 read/delete-only notification method tables (`UserPush`, `UserTelegram`,
/// `UserSlack`, `UserMicrosoftTeams`, `UserMattermost`, `UserWebhook`) directly from PG,
/// selecting ONLY safe display/handle columns (never tokens, chat IDs, user IDs, or webhook URLs).
async fn list_pg_extra_admin_methods(
    pool: &PgPool,
    project_id: &str,
    user_id: &str,
) -> Result<Vec<Value>, DomainError> {
    let (Ok(pid), Ok(uid)) = (Uuid::parse_str(project_id), Uuid::parse_str(user_id)) else {
        return Ok(Vec::new());
    };
    let rows: Vec<ExtraAdminMethodRow> = sqlx::query_as(LIST_EXTRA_ADMIN_METHODS_SQL)
        .bind(pid)
        .bind(uid)
        .fetch_all(pool)
        .await
        .map_err(|err| DomainError::Internal(err.to_string()))?;
    Ok(rows
        .into_iter()
        .map(|(label, id, ident, is_verified, created_at)| {
            let mut v = json!({
                "methodId": id.to_string(),
                "methodType": label,
                "maskedIdentifier": mask_handle(&ident),
                "isVerified": is_verified,
                "isAddedByAdmin": false,
                "isUsableUnverified": false,
                "isAdminAddable": false,
            });
            if let (Some(ts), Some(obj)) = (created_at, v.as_object_mut()) {
                obj.insert(
                    "createdAt".to_string(),
                    json!(ts.to_rfc3339_opts(SecondsFormat::Millis, true)),
                );
            }
            v
        })
        .collect())
}

async fn find_owned_pg_extra_method(
    pool: &PgPool,
    kind: AdminMethodKind,
    project_id: &str,
    user_id: &str,
    method_id: &str,
) -> Result<Option<(String, bool)>, DomainError> {
    let label = kind.meta().label;
    Ok(list_pg_extra_admin_methods(pool, project_id, user_id)
        .await?
        .into_iter()
        .find(|v| {
            v.get("methodType").and_then(Value::as_str) == Some(label)
                && v.get("methodId")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(method_id))
        })
        .map(|v| {
            (
                v.get("maskedIdentifier")
                    .and_then(Value::as_str)
                    .unwrap_or(IDENTIFIER_MASK)
                    .to_string(),
                v.get("isVerified")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
            )
        }))
}

/// What the removal of a method costs its person, on any of the 10 notification method tables of
/// PostgreSQL: the rules that go with it, and whether On-Call Readiness says that a page still
/// reaches them.
async fn pg_deletion_impact_all_channels(
    pool: &PgPool,
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
    kind: AdminMethodKind,
    method_id: &str,
) -> Result<Value, DomainError> {
    let pid = Uuid::parse_str(project_id)
        .map_err(|_| DomainError::BadData("Invalid project ID.".into()))?;
    let uid =
        Uuid::parse_str(user_id).map_err(|_| DomainError::BadData("Invalid user ID.".into()))?;
    let mid = Uuid::parse_str(method_id)
        .map_err(|_| DomainError::BadData("Invalid method ID.".into()))?;
    let meta = kind.meta();
    let exists: bool = sqlx::query_scalar(meta.exists_sql)
        .bind(mid)
        .bind(pid)
        .bind(uid)
        .fetch_one(pool)
        .await
        .map_err(|err| DomainError::Internal(err.to_string()))?;
    if !exists {
        return Err(DomainError::NotFound(
            "Notification method not found.".to_string(),
        ));
    }

    let disable_fallback: Option<bool> = sqlx::query_scalar(
        r#"SELECT "disableOnCallNotificationFallback" FROM "Project" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(pid)
    .fetch_optional(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    let is_fallback_enabled = !disable_fallback.unwrap_or(false);

    const RULE_LIMIT: i64 = 1000;
    let rule_rows = sqlx::query(
        r#"SELECT "ruleType", "incidentSeverityId", "alertSeverityId",
                  "userEmailId", "userSmsId", "userCallId", "userWhatsAppId",
                  "userPushId", "userTelegramId", "userSlackId",
                  "userMicrosoftTeamsId", "userMattermostId", "userWebhookId"
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL
           LIMIT $3"#,
    )
    .bind(pid)
    .bind(uid)
    .bind(RULE_LIMIT + 1)
    .fetch_all(pool)
    .await
    .map_err(|err| DomainError::Internal(err.to_string()))?;
    let is_truncated = i64::try_from(rule_rows.len()).unwrap_or(0) > RULE_LIMIT;

    let mut rules_deleted_count = 0u32;
    let mut deleted_cells: HashSet<(String, Option<Uuid>, Option<Uuid>)> = HashSet::new();
    let mut surviving_cells: HashSet<(String, Option<Uuid>, Option<Uuid>)> = HashSet::new();
    for row in rule_rows.iter().take(RULE_LIMIT as usize) {
        let rule_type: String = row
            .try_get::<Option<String>, _>("ruleType")
            .ok()
            .flatten()
            .unwrap_or_default();
        let inc_sev: Option<Uuid> = row.try_get("incidentSeverityId").ok().flatten();
        let alert_sev: Option<Uuid> = row.try_get("alertSeverityId").ok().flatten();
        let matches_deleted = meta
            .rule_fk
            .is_some_and(|col| row.try_get::<Option<Uuid>, _>(col).ok().flatten() == Some(mid));
        let is_shift = matches!(
            rule_type.as_str(),
            "When user goes on call" | "When user goes off call"
        );
        let cell = (rule_type, inc_sev, alert_sev);
        if matches_deleted {
            rules_deleted_count = rules_deleted_count.saturating_add(1);
            if !is_shift {
                deleted_cells.insert(cell);
            }
        } else if !is_shift {
            surviving_cells.insert(cell);
        }
    }
    let coverage_lost_count = deleted_cells
        .iter()
        .filter(|cell| !surviving_cells.contains(*cell))
        .count();

    let left = match &state.paging_methods {
        Some(methods) => methods
            .left_without(pid, uid, mid)
            .await
            .map_err(DomainError::from)?,
        None => None,
    };
    let reachability = left.map_or(Reachability::Unknown, |left| left.reachability);
    Ok(json!({
        "rulesDeletedCount": rules_deleted_count,
        "coverageLostCount": u32::try_from(coverage_lost_count).unwrap_or(u32::MAX),
        // Null when nothing can say: none left is not to be read there then.
        "verifiedMethodCountAfterDeletion": left.map(|left| left.count),
        "reachability": reachability,
        "isFallbackEnabled": is_fallback_enabled,
        "isTruncated": is_truncated,
    }))
}

pub(super) async fn admin_list_notification_methods(
    State(state): State<Arc<CoreDomainState>>,
    Path(user_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, target_uid) = authorize_method_read(
        &state,
        &headers,
        qp,
        &user_id,
        ADMIN_METHOD_READ_PERMISSIONS,
        "Only Project Owners or Admins can manage another user's notification methods.",
    )
    .await?;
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
    let mut methods: Vec<Value> = state
        .store
        .list_notification_channels_for_user(&project_id, &target_uid)
        .await?
        .iter()
        .filter_map(|ch| admin_method_view(ch, allow_unverified))
        .collect();
    if let Some(pool) = state.store.pg_pool() {
        methods.extend(list_pg_extra_admin_methods(pool, &project_id, &target_uid).await?);
    }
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
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (props, project_id) = authorize_admin_method_manage(
        &state,
        &headers,
        qp,
        Some(payload.clone()),
        "Only Project Owners or Admins can add notification methods for another user.",
    )
    .await?;
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let raw_type = payload
        .get("methodType")
        .and_then(Value::as_str)
        .unwrap_or_default();
    let admin_kind = AdminMethodKind::parse(raw_type)
        .filter(|k| *k != AdminMethodKind::IncomingCallNumber)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !admin_kind.is_admin_addable() {
        return Err(DomainError::BadData(ADMIN_ADDABLE_ONLY_MESSAGE.to_string()));
    }
    let meta = admin_kind.meta();
    let method_type = meta
        .verifiable
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    let person = MethodOwner {
        project_id: &project_id,
        user_id: &target_uid,
    };
    let value = read_new_address(&state, &payload, method_type, meta.label, person, None).await?;
    let actor = props.user_id.as_deref();
    let owner = owner_to_tell(&state, actor, &target_uid, &project_id).await?;
    let is_added_by_admin = !props
        .user_id
        .as_deref()
        .is_some_and(|actor| actor.eq_ignore_ascii_case(&target_uid));
    let allow_unverified = allow_unverified_admin_phone_for_server(&state).await;
    let skip_first_code = is_added_by_admin
        && allow_unverified
        && matches!(
            method_type,
            VerificationChannelKind::Sms | VerificationChannelKind::Call
        );
    let mut record = NotificationChannelRecord {
        id: Uuid::new_v4().to_string(),
        kind: method_type,
        project_id: project_id.clone(),
        user_id: target_uid.clone(),
        address: value,
        is_verified: false,
        is_added_by_admin,
        verification_code_digest: None,
        verification_code_expires_at_ms: None,
        verification_failed_attempts: 0,
        verification_code_sent_at_ms: None,
        last_send_error: None,
        referenced_by_rules_count: 0,
    };
    if !skip_first_code {
        let client = client_ip(&state, &headers, peer);
        assert_code_may_be_sent_now(&state, &record, true, &client).await?;
    }

    let mut was_code_sent = false;
    if let (Some(records), Some(table), Some(addr_col)) = (
        state.records.as_ref(),
        find_table(meta.table),
        meta.address_col,
    ) {
        let mut create_data = Map::new();
        create_data.insert("projectId".to_string(), json!(project_id));
        create_data.insert("userId".to_string(), json!(target_uid));
        create_data.insert(addr_col.to_string(), json!(record.address));
        create_data.insert("isVerified".to_string(), json!(false));
        create_data.insert("isAddedByAdmin".to_string(), json!(is_added_by_admin));
        create_data.insert(
            "verificationCode".to_string(),
            json!(format!("cleared:{}", Uuid::new_v4())),
        );
        if let Some(actor) = props.user_id.as_deref() {
            create_data.insert("createdByUserId".to_string(), json!(actor));
        }
        let created = records
            .create(table, create_data, &InteractionProps::root(), Vec::new())
            .await
            .map_err(DomainError::from)?;
        if let Some(id) = created.record.get("_id").and_then(Value::as_str) {
            record.id = id.to_string();
        }
        // The create sends the first code itself.
        let sent_at = created.record.get("verificationCodeSentAt");
        was_code_sent = sent_at.is_some_and(|at| !at.is_null());
    }

    let saved = if skip_first_code || was_code_sent {
        if state.records.is_none() {
            state
                .store
                .upsert_notification_channel(record.clone())
                .await?;
        }
        record
    } else {
        send_new_verification_code(&state, record).await?
    };
    let view = admin_method_view(&saved, allow_unverified)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let masked = view
        .get("maskedIdentifier")
        .and_then(Value::as_str)
        .unwrap_or(IDENTIFIER_MASK);
    let is_usable_unverified = view
        .get("isUsableUnverified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    record_admin_method_change(
        &state,
        AdminMethodOwnerNotice {
            meta,
            action: "create",
            record_id: &saved.id,
            actor_uid: props.user_id.as_deref(),
            target_uid: &target_uid,
            project_id: &project_id,
            masked_identifier: masked,
            replaced_masked_identifier: None,
            removed_was_verified: None,
            is_usable_unverified,
        },
        &props,
        owner.as_ref(),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn admin_notification_method_deletion_impact(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (project_id, target_uid) = authorize_method_read(
        &state,
        &headers,
        qp,
        &user_id,
        ADMIN_METHOD_MANAGE_PERMISSIONS,
        "Only Project Owners or Admins can inspect deletion impact.",
    )
    .await?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let admin_kind = AdminMethodKind::parse(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(
            TARGET_NOT_PROJECT_MEMBER_MESSAGE.to_string(),
        ));
    }
    if let Some(pool) = state.store.pg_pool() {
        let body = pg_deletion_impact_all_channels(
            pool,
            &state,
            &project_id,
            &target_uid,
            admin_kind,
            &mid,
        )
        .await?;
        return Ok(Json(body));
    }
    let Some(vkind) = admin_kind.meta().verifiable else {
        return Err(DomainError::NotFound(
            "Notification method not found.".to_string(),
        ));
    };
    let impact = state
        .store
        .get_notification_method_deletion_impact(&project_id, &target_uid, vkind, &mid)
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
    let (_, project_id) = authorize_admin_method_manage(
        &state,
        &headers,
        qp,
        None,
        "Only Project Owners or Admins can resend verification codes for another user.",
    )
    .await?;
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let admin_kind = AdminMethodKind::parse(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()));
    }
    let meta = admin_kind.meta();
    let Some(kind) = meta.verifiable else {
        return Err(DomainError::BadData(format!(
            "{} notification methods do not use a verification code.",
            meta.label
        )));
    };
    let channel = state
        .store
        .get_notification_channel(kind, &mid)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && c.user_id.eq_ignore_ascii_case(&target_uid)
        })
        .ok_or_else(|| DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()))?;
    send_new_verification_code(&state, channel).await?;
    Ok(Json(json!({})))
}

/// Gives a method back the address it had `before` an administrator changed it to `changed_to`,
/// with all that belongs to that address, since the code for the new one did not go out. One that
/// was deleted or changed again meanwhile, or proved to be the person's, stays as it is.
async fn take_back_new_address(
    state: &CoreDomainState,
    meta: &AdminMethodMeta,
    before: &NotificationChannelRecord,
    changed_to: &str,
) -> Result<(), DomainError> {
    let (Some(records), Some(table), Some(address)) = (
        state.records.as_ref(),
        find_table(meta.table),
        meta.address_col,
    ) else {
        return (state.store)
            .upsert_notification_channel(before.clone())
            .await;
    };
    let time = |ms: Option<i64>| json!(ms.and_then(iso_millis));
    let still = Map::from_iter([
        ("_id".to_string(), json!(before.id)),
        (address.to_string(), json!(changed_to)),
        ("isVerified".to_string(), json!(false)),
    ]);
    let code = before.verification_code_digest.clone();
    let code = code.unwrap_or_else(|| format!("cleared:{}", Uuid::new_v4()));
    let former = Map::from_iter([
        (address.to_string(), json!(before.address)),
        ("isVerified".to_string(), json!(before.is_verified)),
        (
            "isAddedByAdmin".to_string(),
            json!(before.is_added_by_admin),
        ),
        ("verificationCode".to_string(), json!(code)),
        (
            "verificationCodeExpiresAt".to_string(),
            time(before.verification_code_expires_at_ms),
        ),
        (
            "verificationFailedAttempts".to_string(),
            json!(before.verification_failed_attempts),
        ),
        (
            "verificationCodeSentAt".to_string(),
            time(before.verification_code_sent_at_ms),
        ),
    ]);
    records
        .update_by(
            table,
            UpdateBy::new(still, former, InteractionProps::root()),
        )
        .await?;
    Ok(())
}

pub(super) async fn admin_update_notification_method(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let (props, project_id) = authorize_admin_method_manage(
        &state,
        &headers,
        qp,
        Some(payload.clone()),
        "Only Project Owners or Admins can update notification methods.",
    )
    .await?;
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let admin_kind = AdminMethodKind::parse(&method_type)
        .filter(|k| *k != AdminMethodKind::IncomingCallNumber)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !admin_kind.is_admin_addable() {
        return Err(DomainError::BadData(
            ADMIN_UPDATABLE_ONLY_MESSAGE.to_string(),
        ));
    }
    let meta = admin_kind.meta();
    let kind = meta
        .verifiable
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(
            TARGET_NOT_PROJECT_MEMBER_MESSAGE.to_string(),
        ));
    }
    let mut channel = state
        .store
        .get_notification_channel(kind, &mid)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && c.user_id.eq_ignore_ascii_case(&target_uid)
        })
        .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
    let old_masked = mask_identifier(&channel.address, kind == VerificationChannelKind::Email);
    let was_verified = channel.is_verified;
    let mut before = channel.clone();
    let person = MethodOwner {
        project_id: &project_id,
        user_id: &target_uid,
    };
    let address = read_new_address(&state, &payload, kind, meta.label, person, Some(&mid)).await?;
    let actor = props.user_id.as_deref();
    let owner = owner_to_tell(&state, actor, &target_uid, &project_id).await?;
    let allow_unverified = allow_unverified_admin_phone_for_server(&state).await;
    channel.address = address;
    channel.is_verified = false;
    channel.is_added_by_admin = !props
        .user_id
        .as_deref()
        .is_some_and(|actor| actor.eq_ignore_ascii_case(&target_uid));
    let is_new_address = channel.address != before.address;
    if is_new_address {
        channel.verification_code_sent_at_ms = None;
    } else {
        // Its next code waits for the minute after this one, even when this one does not go out.
        before.verification_code_sent_at_ms = Some(state.now_ms());
    }
    let skip_first_code = channel.is_added_by_admin
        && allow_unverified
        && matches!(
            kind,
            VerificationChannelKind::Sms | VerificationChannelKind::Call
        );
    if !skip_first_code {
        let client = client_ip(&state, &headers, peer);
        assert_code_may_be_sent_now(&state, &channel, is_new_address, &client).await?;
    }
    if let (Some(records), Some(table), Some(addr_col), Ok(mid_uuid)) = (
        state.records.as_ref(),
        find_table(meta.table),
        meta.address_col,
        Uuid::parse_str(&mid),
    ) {
        let mut update_data = Map::new();
        update_data.insert(addr_col.to_string(), json!(channel.address));
        update_data.insert("isVerified".to_string(), json!(false));
        update_data.insert(
            "isAddedByAdmin".to_string(),
            json!(channel.is_added_by_admin),
        );
        if skip_first_code {
            update_data.insert(
                "verificationCode".to_string(),
                json!(format!("cleared:{}", Uuid::new_v4())),
            );
            update_data.insert("verificationCodeExpiresAt".to_string(), Value::Null);
            update_data.insert("verificationFailedAttempts".to_string(), json!(0));
            update_data.insert("verificationCodeSentAt".to_string(), Value::Null);
        }
        records
            .update_by(
                table,
                UpdateBy::by_id(mid_uuid, update_data, InteractionProps::root()),
            )
            .await
            .map_err(DomainError::from)?;
    }
    if skip_first_code {
        channel.verification_code_digest = None;
        channel.verification_code_expires_at_ms = None;
        channel.verification_failed_attempts = 0;
        channel.verification_code_sent_at_ms = None;
        if state.records.is_none() {
            state
                .store
                .upsert_notification_channel(channel.clone())
                .await?;
        }
    } else {
        let changed_to = channel.address.clone();
        channel = match send_new_verification_code(&state, channel).await {
            Ok(issued) => issued,
            Err(refusal) => {
                // Their pages go on where they went before.
                let taken_back = take_back_new_address(&state, meta, &before, &changed_to).await;
                if let Err(error) = taken_back {
                    tracing::error!(%error, "A number was changed, but its code did not go out");
                }
                return Err(refusal);
            }
        };
    }
    let view = admin_method_view(&channel, allow_unverified)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    let new_masked = view
        .get("maskedIdentifier")
        .and_then(Value::as_str)
        .unwrap_or(IDENTIFIER_MASK);
    let is_usable_unverified = view
        .get("isUsableUnverified")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    record_admin_method_change(
        &state,
        AdminMethodOwnerNotice {
            meta,
            action: "update",
            record_id: &mid,
            actor_uid: props.user_id.as_deref(),
            target_uid: &target_uid,
            project_id: &project_id,
            masked_identifier: new_masked,
            replaced_masked_identifier: Some(&old_masked),
            removed_was_verified: Some(was_verified),
            is_usable_unverified,
        },
        &props,
        owner.as_ref(),
    )
    .await;
    Ok(Json(view))
}

pub(super) async fn admin_delete_notification_method(
    State(state): State<Arc<CoreDomainState>>,
    Path((user_id, method_type, method_id)): Path<(String, String, String)>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let (props, project_id) = authorize_admin_method_manage(
        &state,
        &headers,
        qp,
        None,
        "Only Project Owners or Admins can delete notification methods.",
    )
    .await?;
    let target_uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let mid = parse_uuid(&method_id, "Invalid method ID.")?;
    let admin_kind = AdminMethodKind::parse(&method_type)
        .ok_or_else(|| DomainError::BadData("Invalid methodType.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&project_id, &target_uid)
        .await?
    {
        return Err(DomainError::BadData(
            TARGET_NOT_PROJECT_MEMBER_MESSAGE.to_string(),
        ));
    }
    let meta = admin_kind.meta();
    let (before_masked, was_verified) = if let Some(vkind) = meta.verifiable {
        let ch = state
            .store
            .get_notification_channel(vkind, &mid)
            .await?
            .filter(|c| {
                c.project_id.eq_ignore_ascii_case(&project_id)
                    && c.user_id.eq_ignore_ascii_case(&target_uid)
            })
            .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?;
        let is_email = vkind == VerificationChannelKind::Email;
        (mask_identifier(&ch.address, is_email), ch.is_verified)
    } else if let Some(pool) = state.store.pg_pool() {
        find_owned_pg_extra_method(pool, admin_kind, &project_id, &target_uid, &mid)
            .await?
            .ok_or_else(|| DomainError::NotFound("Notification method not found.".to_string()))?
    } else {
        return Err(DomainError::NotFound(
            "Notification method not found.".to_string(),
        ));
    };

    let notice = AdminMethodOwnerNotice {
        meta,
        action: "delete",
        record_id: &mid,
        actor_uid: props.user_id.as_deref(),
        target_uid: &target_uid,
        project_id: &project_id,
        masked_identifier: &before_masked,
        replaced_masked_identifier: None,
        removed_was_verified: Some(was_verified),
        is_usable_unverified: false,
    };
    let owner = owner_to_tell(&state, notice.actor_uid, &target_uid, &project_id).await?;
    let told = owner.map(|owner| (admin_method_email(&state, &owner, &notice), owner.mail));
    let job = told
        .as_ref()
        .and_then(|(email, mail)| mail.job_of_owed(email));
    if let (Some(records), Some(table), Ok(mid_uuid)) = (
        state.records.as_ref(),
        find_table(meta.table),
        Uuid::parse_str(&mid),
    ) {
        if let (Some(rule_table), Some(fk_col)) = (find_table("UserNotificationRule"), meta.rule_fk)
        {
            let mut rule_query = Map::new();
            rule_query.insert("projectId".to_string(), json!(project_id));
            rule_query.insert("userId".to_string(), json!(target_uid));
            rule_query.insert(fk_col.to_string(), json!(mid));
            let _ = records
                .delete_by(
                    rule_table,
                    DeleteBy::new(rule_query, InteractionProps::root()),
                )
                .await;
        }
        let mut delete_by = DeleteBy::by_id(mid_uuid, InteractionProps::root());
        delete_by.jobs.extend(job.clone());
        records
            .delete_by(table, delete_by)
            .await
            .map_err(DomainError::from)?;
    } else if let Some(pool) = state.store.pg_pool() {
        let (Ok(pid), Ok(uid), Ok(mid_uuid)) = (
            Uuid::parse_str(&project_id),
            Uuid::parse_str(&target_uid),
            Uuid::parse_str(&mid),
        ) else {
            return Err(DomainError::BadData("Invalid UUID.".to_string()));
        };
        if let Some(rule_sql) = meta.rule_delete_sql {
            let _ = sqlx::query(rule_sql)
                .bind(pid)
                .bind(uid)
                .bind(mid_uuid)
                .execute(pool)
                .await;
        }
        let failed = |error: sqlx::Error| DomainError::Internal(error.to_string());
        let mut write = pool.begin().await.map_err(failed)?;
        let removed = sqlx::query(meta.soft_delete_sql)
            .bind(mid_uuid)
            .bind(pid)
            .bind(uid)
            .execute(&mut *write)
            .await
            .map_err(failed)?;
        if let Some(job) = job.as_ref().filter(|_| removed.rows_affected() > 0) {
            job.queue_on(&mut write).await.map_err(failed)?;
        }
        write.commit().await.map_err(failed)?;
    } else if let Some(vkind) = meta.verifiable {
        state.store.delete_notification_channel(vkind, &mid).await?;
    }

    if let Some(methods) = &state.paging_methods {
        methods.clear_readiness_cache(Some(&project_id));
    }
    emit_admin_method_audit_log(&state, &notice, &props).await;
    if let Some((email, mail)) = told.filter(|_| job.is_none()) {
        mail.send_or_owe(&email).await;
    }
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
    let user = assert_authenticated_user(&props)?;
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
        assert_project_standing_for_member(&state, &headers, &props, &project_id, &user).await?;
        let channel_cfg = custom_channel_config_from_row(&state, cid, &row);
        let about = NotificationAbout {
            project_id: Some(project),
            ..NotificationAbout::default()
        };
        if let Some(refused) = build_live_channel_dispatcher(&state, pool)
            .refuse_for_blocked_project(DeliveryChannel::CustomChannel, &about)
            .await
        {
            return Ok(Json(json!({
                "ok": false,
                "responseStatusCode": 403,
                "statusMessage": refused.status_message,
            })));
        }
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
    let project = assert_sender_is_member_of(&props, body_id("projectId"))?;
    assert_project_standing_for_member(&state, &headers, &props, &project.to_string(), &user)
        .await?;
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
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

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
            ClientPeer(None),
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
        let r2 = generate_user_backup_codes(
            State(state),
            ClientPeer(None),
            headers,
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(r2.status(), StatusCode::OK);
        Ok(())
    }

    #[tokio::test]
    async fn admin_delete_notification_method_pg_pool_fallback_soft_deletes_method_and_rules(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let project_id = Uuid::new_v4();
        let admin_id = Uuid::new_v4();
        let member_id = Uuid::new_v4();
        let team_id = Uuid::new_v4();
        let email_id = Uuid::new_v4();
        let rule_id = Uuid::new_v4();

        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, 'Notify Admin Del', $2, 1)"#,
        )
        .bind(project_id)
        .bind(format!("notify-del-{}", &project_id.to_string()[..8]))
        .execute(&pool)
        .await?;
        for (uid, email, name, slug_prefix) in [
            (admin_id, "admin-del@acme.test", "Admin Del", "admin-del"),
            (
                member_id,
                "member-del@acme.test",
                "Member Del",
                "member-del",
            ),
        ] {
            sqlx::query(
                r#"INSERT INTO "User" ("_id", "email", "name", "slug", "password", "isEmailVerified",
                   "isMasterAdmin", "isBlocked", "enableTwoFactorAuth", "version")
                   VALUES ($1, $2, $3, $4, 'hash', true, false, false, false, 1)"#,
            )
            .bind(uid)
            .bind(email)
            .bind(name)
            .bind(format!("{slug_prefix}-{}", &uid.to_string()[..8]))
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
               VALUES ($1, $2, 'Ops', 'ops-del', 1)"#,
        )
        .bind(team_id)
        .bind(project_id)
        .execute(&pool)
        .await?;
        for uid in [admin_id, member_id] {
            sqlx::query(
                r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
                   VALUES ($1, $2, $3, $4, true, 1)"#,
            )
            .bind(Uuid::new_v4())
            .bind(project_id)
            .bind(team_id)
            .bind(uid)
            .execute(&pool)
            .await?;
        }
        sqlx::query(
            r#"INSERT INTO "UserEmail" (
                   "_id", "projectId", "userId", "email", "isVerified", "isAddedByAdmin",
                   "verificationCode", "verificationFailedAttempts", "version"
               ) VALUES ($1, $2, $3, 'member-del@acme.test', true, true, '000000', 0, 1)"#,
        )
        .bind(email_id)
        .bind(project_id)
        .bind(member_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "UserNotificationRule" (
                   "_id", "projectId", "userId", "userEmailId", "ruleType",
                   "notifyAfterMinutes", "repeatEveryMinutes", "pushNotificationLevel", "version"
               ) VALUES ($1, $2, $3, $4, 'When incident created', 0, 0, 'Critical', 1)"#,
        )
        .bind(rule_id)
        .bind(project_id)
        .bind(member_id)
        .bind(email_id)
        .execute(&pool)
        .await?;

        let auth = Arc::new(InMemoryAuthResolver::new("admin-del-pg-secret"));
        auth.add_project(ProjectAuthState {
            project_id: project_id.to_string(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            admin_id.to_string(),
            UserGlobalAccessPermission {
                project_ids: vec![project_id.to_string()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        auth.set_user_tenant_permissions(
            admin_id.to_string(),
            project_id.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            Vec::new(),
        );
        let tok = auth.sign_user_jwt(&UserSessionClaims {
            user_id: admin_id.to_string(),
            session_id: Some("sess-admin-del".into()),
            is_master_admin: false,
            exp: None,
        })?;
        // Deliberately leave state.records = None to exercise the PgPool fallback path.
        let store: Arc<dyn CoreStore> = Arc::new(PgCoreStore::new(pool.clone()));
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            auth as Arc<dyn AuthResolver>,
            store,
        ));
        let mut headers = HeaderMap::new();
        headers.insert(
            axum::http::header::AUTHORIZATION,
            format!("Bearer {tok}").parse()?,
        );
        headers.insert("tenantid", project_id.to_string().parse()?);

        let _ = admin_delete_notification_method(
            State(state),
            Path((
                member_id.to_string(),
                "email".to_string(),
                email_id.to_string(),
            )),
            headers,
            Query(HashMap::new()),
        )
        .await?;

        let email_deleted: bool = sqlx::query_scalar(
            r#"SELECT "deletedAt" IS NOT NULL FROM "UserEmail" WHERE "_id" = $1"#,
        )
        .bind(email_id)
        .fetch_one(&pool)
        .await?;
        assert!(email_deleted, "UserEmail must be soft-deleted");

        let rule_deleted: bool = sqlx::query_scalar(
            r#"SELECT "deletedAt" IS NOT NULL FROM "UserNotificationRule" WHERE "_id" = $1"#,
        )
        .bind(rule_id)
        .fetch_one(&pool)
        .await?;
        assert!(
            rule_deleted,
            "linked UserNotificationRule must be soft-deleted"
        );
        Ok(())
    }
}
