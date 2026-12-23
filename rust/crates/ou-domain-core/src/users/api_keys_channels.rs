//! ApiKeyAPI, Telegram, workspace/webhook test channels, and push devices.

use super::*;
use crate::shown_image_access::enrich_props_for_project;
use ou_db_pg::{find_table, DatabaseRequestType, PgHookRegistry, PlanType, RbacEngine};
use ou_model_hooks::api_key::{ApiKeyHooks, API_KEY_CACHE_GENERATION_NAMESPACE};
use ou_notifications::user_notification_rule_defaults::{
    add_default_notification_rules_for_verified_method_with_options, DefaultLadderSource,
    VerifiedNotificationMethod,
};
use sqlx::PgPool;
use std::time::Duration;

/// Exact Node refusal when Telegram bot username is not configured (`UserTelegramAPI.ts:124`).
pub const TELEGRAM_BOT_NOT_CONFIGURED_MESSAGE: &str =
    "Telegram bot is not configured. Please contact your OneUptime administrator.";

/// Exact Node refusal when neither sound nor volume is given (`UserPushAPI.ts:1120`).
pub const CRITICAL_ALERT_PREFS_EMPTY_MESSAGE: &str =
    "Give a critical alert sound, a critical alert volume, or both.";

/// Exact Node refusal when a push device belongs to a project the caller is no longer in
/// (`UserPushAPI.ts:283`).
pub const PUSH_NOT_PROJECT_MEMBER_MESSAGE: &str =
    "You are not authorized to access this project's data.";

async fn seed_default_rules_for_push_device(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
    device_id: &str,
) {
    let Some(pool) = state.store.pg_pool() else {
        return;
    };
    let (Ok(pid), Ok(uid), Ok(did)) = (
        Uuid::parse_str(project_id.trim()),
        Uuid::parse_str(user_id.trim()),
        Uuid::parse_str(device_id.trim()),
    ) else {
        return;
    };
    if let Err(err) = add_default_notification_rules_for_verified_method_with_options(
        pool,
        None,
        pid,
        uid,
        VerifiedNotificationMethod::Push(did),
        DefaultLadderSource::ReadFromProject,
    )
    .await
    {
        tracing::error!(
            project_id = %pid,
            user_id = %uid,
            device_id = %did,
            error = %err,
            "Failed to seed default notification rules for push device"
        );
    }
}

/// Duration for the bumped API key cache generation token in Valkey (matches `DEFAULT_GENERATION_TTL`).
const API_KEY_GENERATION_TTL: Duration = Duration::from_secs(24 * 60 * 60);

fn pg_service_for_api_key(state: &CoreDomainState, pool: &PgPool) -> Arc<PgService> {
    if let Some(svc) = state.records.as_ref() {
        return Arc::clone(svc);
    }
    let mut registry = PgHookRegistry::new();
    let hooks = ApiKeyHooks::new(None);
    if let Err(err) = registry.register("ApiKey", Arc::new(hooks)) {
        tracing::warn!(error = %err, "failed to register fallback ApiKeyHooks");
    }
    let cfg = PgServiceConfig {
        hooks: registry,
        rbac: RbacEngine::new().with_billing_enabled(state.config.billing_enabled),
        encryption_secret: state.config.encryption_secret.clone(),
        ..PgServiceConfig::default()
    };
    Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        cfg,
    ))
}

async fn bump_api_key_cache_generation(state: &CoreDomainState) {
    let Some(cache) = state.cache.as_ref() else {
        return;
    };
    let key = format!("{API_KEY_CACHE_GENERATION_NAMESPACE}-all");
    if let Err(err) = cache
        .set(&key, Uuid::new_v4().to_string(), API_KEY_GENERATION_TTL)
        .await
    {
        tracing::warn!(
            key,
            error = %err,
            "failed to bump api-key cache generation after reset"
        );
    }
}

// ============================================================================
// ApiKeyAPI's own route: a key made over (hash-only storage, the new secret
// answered once with Cache-Control: no-store). Making a key is BaseAPI's
// create, which the app's table routes answer, as Node's do.
// ============================================================================

pub(super) async fn reset_api_key(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let key_id = parse_uuid(&id, "Invalid API key ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;

    if let Some(pool) = state.store.pg_pool() {
        let key_uuid = Uuid::parse_str(&key_id)
            .map_err(|_| DomainError::BadData("Invalid API key ID.".to_string()))?;
        let api_key_table = find_table("ApiKey").ok_or_else(|| {
            DomainError::Internal("ApiKey table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_api_key(&state, pool);

        let new_plaintext = generate_random_secret_uuid();
        let new_hash = crate::api_key_hash(&new_plaintext, &state.config.encryption_secret);
        let new_hint = secret_hint(&new_plaintext);
        let update_data = Map::from_iter([
            ("apiKey".to_string(), Value::String(new_hash)),
            ("apiKeyHint".to_string(), Value::String(new_hint.clone())),
        ]);
        let id_query = Map::from_iter([("_id".to_string(), Value::String(key_id.clone()))]);

        // Run the full PgService update access check (TableBillingAccessControl PlanType::Growth,
        // unpaid-subscription lockout, read-only credential refusal, Read-for-Write ReadProjectApiKey,
        // table update permission, and column update permissions on apiKey/apiKeyHint).
        service.rbac().check_update_permission(
            api_key_table,
            &id_query,
            &update_data,
            &caller_props,
        )?;

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("name".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let Some(row) = service
            .find_one_updatable_by_id(api_key_table, key_uuid, &select, &caller_props)
            .await?
        else {
            return Err(service
                .get_unwritten_by_id_error(
                    api_key_table,
                    key_uuid,
                    &caller_props,
                    DatabaseRequestType::Update,
                )
                .await
                .into());
        };

        // The key's new value hands its taker everything the key may do: it goes only to who could
        // give the key each permission it allows, at its labels (Node's
        // `ApiKeyService.onUpdatePermitted`, `ApiKeyPermissionService.assertCallerCanTakeKey`).
        if !caller_props.is_root && !caller_props.is_master_admin {
            let key_name = row
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_string();
            let allows = state.store.api_key_allow_rows(&key_id, &project_id).await?;
            if let Some(permission) = ou_db_pg::grant_ceiling::first_api_key_permission_not_givable(
                &caller_props,
                &project_id,
                &allows,
            ) {
                return Err(DomainError::NotAuthorized(
                    ou_db_pg::grant_ceiling::api_key_take_refused_message(&key_name, permission),
                ));
            }
        }

        // Write through PgService with is_root=true (preserving caller actor attribution for
        // lastModifiedBy* and Enterprise AuditLog) so ApiKeyHooks accepts the hashed secret write
        // and runs on_update_success cache invalidation (including api-key-cache-generation-all).
        let mut write_props = caller_props.clone();
        write_props.is_root = true;
        let updated = service
            .update_one_by_id(api_key_table, key_uuid, update_data, None, &write_props)
            .await?;
        if updated == 0 {
            return Err(service
                .get_unwritten_by_id_error(
                    api_key_table,
                    key_uuid,
                    &caller_props,
                    DatabaseRequestType::Update,
                )
                .await
                .into());
        }
        // Ensure the shared cache generation is bumped so PgAuthResolver drops the old key at once
        // even when state.records was wired without HookCache or is not set.
        bump_api_key_cache_generation(&state).await;

        return Ok(no_store_json(
            StatusCode::OK,
            json!({
                "apiKey": new_plaintext,
                "apiKeyHint": new_hint,
            }),
        ));
    }

    assert_credential_can_write(&props)?;
    if state.config.billing_enabled && !props.is_root && !props.is_master_admin {
        if props.is_subscription_unpaid {
            return Err(DomainError::PaymentRequired(
                "Your subscription is unpaid. Please update your payment method to continue."
                    .to_string(),
            ));
        }
        let plan_ok = props
            .current_plan
            .is_some_and(|plan| plan.satisfies(PlanType::Growth));
        if !plan_ok {
            return Err(DomainError::PaymentRequired(
                "This feature requires the Growth plan or higher.".to_string(),
            ));
        }
    }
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
    bump_api_key_cache_generation(&state).await;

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

pub(super) async fn telegram_verification_info(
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
                raw.and_then(|s| state.config.read_stored_value(&s))
            })
            .await;
        server_cfg.telegram.bot_username
    } else {
        state
            .store
            .get_global_config()
            .await?
            .telegram_bot_username
            .or_else(|| {
                EnvSource::from_process_env()
                    .ok()
                    .and_then(|e| e.get_non_empty("TELEGRAM_BOT_USERNAME"))
            })
    };
    let clean_bot = bot_username
        .as_deref()
        .map(|s| s.trim().trim_start_matches('@'))
        .filter(|s| !s.is_empty());
    let Some(bot_name) = clean_bot else {
        return Err(DomainError::BadData(
            TELEGRAM_BOT_NOT_CONFIGURED_MESSAGE.to_string(),
        ));
    };

    // Node `UserTelegramAPI.ts:130`: verified rows never expose the verification code,
    // deep link, or `/start` command.
    let effective_code = if rec.is_verified {
        ""
    } else {
        rec.verification_token.as_str()
    };

    let info = build_telegram_verification_info(
        &rec.id,
        effective_code,
        Some(bot_name),
        rec.is_verified,
        (!rec.chat_id.is_empty()).then(|| rec.chat_id.clone()),
    );
    let val = serde_json::to_value(info).map_err(|e| DomainError::Internal(e.to_string()))?;
    Ok(Json(val))
}

pub(super) async fn telegram_resend_verification_code(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_user(&props)?;
    let address = client_ip(&state, &headers, peer);
    assert_within_verification_limit(
        &state,
        VerificationCodeRateLimitBucket::Resend,
        &payload,
        &uid,
        &address,
    )
    .await?;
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

pub(super) async fn handle_testable_channel(
    state: Arc<CoreDomainState>,
    kind: &str,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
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
                    .and_then(|s| state.config.read_stored_value(&s))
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

pub(super) async fn test_slack_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "slack", headers, qp, body).await
}

pub(super) async fn test_microsoft_teams_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "microsoft-teams", headers, qp, body).await
}

pub(super) async fn test_mattermost_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "mattermost", headers, qp, body).await
}

pub(super) async fn test_webhook_channel(
    State(st): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    handle_testable_channel(st, "webhook", headers, qp, body).await
}

/// Server-wide push notifications disabled message (`PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE`).
pub(super) const PUSH_NOTIFICATIONS_TURNED_OFF_MESSAGE: &str = "Push notifications are turned off on this server. Turn them back on in Admin Dashboard to register devices or send push notifications.";

pub(super) fn read_stated_critical_alert_flag(raw: Option<&Value>) -> Option<bool> {
    match raw? {
        Value::Bool(b) => Some(*b),
        Value::String(s) if s == "true" => Some(true),
        Value::String(s) if s == "false" => Some(false),
        _ => None,
    }
}

pub(super) fn is_mobile_push_device_type(device_type: &str) -> bool {
    matches!(device_type, "ios" | "android" | "expo" | "unifiedpush")
}

pub(super) fn read_push_project_id(payload: &serde_json::Map<String, Value>) -> Option<String> {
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

pub(super) fn push_device_token_matches(stored: &str, candidate: &str) -> bool {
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

pub(super) async fn push_register(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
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
    seed_default_rules_for_push_device(&state, &device.project_id, &device.user_id, &device.id)
        .await;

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

pub(super) async fn push_unregister(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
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

pub(super) async fn push_subscription_change(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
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

pub(super) async fn push_test_notification(
    State(state): State<Arc<CoreDomainState>>,
    Path(device_id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid deviceId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_user(&props)?;
    let device = state
        .store
        .get_push_device(&did)
        .await?
        .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&device.project_id, &uid)
        .await?
    {
        return Err(DomainError::NotAuthorized(
            PUSH_NOT_PROJECT_MEMBER_MESSAGE.to_string(),
        ));
    }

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
                state
                    .config
                    .read_stored_value(raw)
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
            url: Some("/dashboard"),
            level,
            sound_name: sound.as_deref(),
            volume,
            category_id: None,
            data,
            tag: Some("test-notification"),
            icon: None,
            badge: None,
            require_interaction: false,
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

pub(super) async fn push_critical_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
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

pub(super) async fn push_critical_alert_preferences(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_user(&props)?;
    let validated_sound: Option<String> = match payload
        .get("sound")
        .or_else(|| payload.get("criticalAlertSound"))
    {
        None | Some(Value::Null) => None,
        Some(sound) => {
            let trimmed = sound
                .as_str()
                .map(str::trim)
                .filter(|s| is_valid_critical_alert_sound(s));
            let Some(valid_sound) = trimmed else {
                return Err(DomainError::BadData(
                    "Invalid critical alert sound. Choose default, klaxon, siren, digital, smoke_alarm or rising.".to_string(),
                ));
            };
            Some(valid_sound.to_string())
        }
    };
    let validated_volume: Option<i64> = match payload
        .get("volume")
        .or_else(|| payload.get("criticalAlertVolume"))
    {
        None | Some(Value::Null) => None,
        Some(vol) => {
            let Some(v) = vol.as_i64().filter(|v| (10..=100).contains(v)) else {
                return Err(DomainError::BadData(
                    "Critical alert volume must be a whole percentage between 10 and 100."
                        .to_string(),
                ));
            };
            Some(v)
        }
    };
    if validated_sound.is_none() && validated_volume.is_none() {
        return Err(DomainError::BadData(
            CRITICAL_ALERT_PREFS_EMPTY_MESSAGE.to_string(),
        ));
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
    let mut updated_count = 0usize;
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
        let mut stored_prefs = d
            .critical_alert_preferences
            .as_object()
            .cloned()
            .unwrap_or_default();
        if let Some(ref sound) = validated_sound {
            stored_prefs.insert("sound".to_string(), json!(sound));
        }
        if let Some(vol) = validated_volume {
            stored_prefs.insert("volume".to_string(), json!(vol));
        }
        d.critical_alert_preferences = Value::Object(stored_prefs);
        state.store.upsert_push_device(d).await?;
        updated_count += 1;
    }

    let mut resp = serde_json::Map::new();
    resp.insert("success".to_string(), json!(true));
    if let Some(sound) = validated_sound {
        resp.insert("criticalAlertSound".to_string(), json!(sound));
    }
    if let Some(vol) = validated_volume {
        resp.insert("criticalAlertVolume".to_string(), json!(vol));
    }
    resp.insert("devicesUpdated".to_string(), json!(updated_count));
    Ok(Json(Value::Object(resp)))
}

pub(super) async fn push_set_verified(
    state: Arc<CoreDomainState>,
    device_id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
    verified: bool,
) -> Result<Json<Value>, DomainError> {
    let did = parse_uuid(&device_id, "Invalid deviceId.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credential_can_write(&props)?;
    let uid = assert_authenticated_user(&props)?;
    let mut device = state
        .store
        .get_push_device(&did)
        .await?
        .filter(|d| d.user_id.eq_ignore_ascii_case(&uid))
        .ok_or_else(|| DomainError::NotFound("Push device not found.".to_string()))?;
    if !state
        .store
        .is_active_project_member(&device.project_id, &uid)
        .await?
    {
        return Err(DomainError::NotAuthorized(
            PUSH_NOT_PROJECT_MEMBER_MESSAGE.to_string(),
        ));
    }
    device.is_verified = verified;
    state.store.upsert_push_device(device.clone()).await?;
    if verified {
        seed_default_rules_for_push_device(&state, &device.project_id, &device.user_id, &device.id)
            .await;
    }
    Ok(Json(json!({
        "deviceId": device.id,
        "isVerified": device.is_verified,
    })))
}

pub(super) async fn push_verify(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    push_set_verified(st, id, headers, qp, true).await
}

pub(super) async fn push_unverify(
    State(st): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    push_set_verified(st, id, headers, qp, false).await
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::state::{
        ApiKeyRecord, CoreDomainConfig, CoreStore, GlobalConfigState, GlobalConfigStore,
        InMemoryCoreStore, ProjectRecord, TeamMemberRecord, TelegramChannelRecord,
        TestableChannelRecord,
    };
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
    use ou_db_pg::{UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission};

    #[tokio::test]
    async fn api_keys_telegram_channels_and_push_devices_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("ak-cov-jwt"));
        let pid = Uuid::new_v4().to_string();
        let uid = Uuid::new_v4().to_string();
        let key_id = Uuid::new_v4().to_string();
        let tg_id = Uuid::new_v4().to_string();
        let ch_slack = Uuid::new_v4().to_string();
        let ch_teams = Uuid::new_v4().to_string();
        let ch_mm = Uuid::new_v4().to_string();
        let ch_wh = Uuid::new_v4().to_string();

        store.insert_project(ProjectRecord::new(&pid, "Ch Proj"));
        store.insert_team_member(TeamMemberRecord {
            id: Uuid::new_v4().to_string(),
            project_id: pid.clone(),
            team_id: String::new(),
            user_id: Some(uid.clone()),
            email: "user@example.com".into(),
            name: "User".into(),
            has_accepted_invitation: true,
            has_signed_up: true,
            invitation_email_sent: true,
            invitation_token: String::new(),
        });
        store.insert_api_key(ApiKeyRecord {
            id: key_id.clone(),
            project_id: pid.clone(),
            name: "Ops Key".into(),
            key_hash: "old-hash".into(),
            api_key_hint: "old".into(),
            expires_at_ms: None,
        });
        store.insert_telegram_channel(TelegramChannelRecord {
            id: tg_id.clone(),
            project_id: pid.clone(),
            user_id: uid.clone(),
            chat_id: "12345".into(),
            verification_token: "verify-tok-1".into(),
            is_verified: false,
        });
        for (cid, kind, target) in [
            (&ch_slack, "slack", "https://hooks.slack.com/services/T/B/X"),
            (
                &ch_teams,
                "microsoft-teams",
                "https://outlook.office.com/webhook/x",
            ),
            (&ch_mm, "mattermost", "https://mm.example.com/hooks/x"),
            (&ch_wh, "webhook", "https://hook.example.com/notify"),
        ] {
            store.insert_testable_channel(TestableChannelRecord {
                id: cid.clone(),
                project_id: pid.clone(),
                user_id: uid.clone(),
                kind: kind.into(),
                target: target.into(),
            });
        }

        auth.add_project(ProjectAuthState {
            project_id: pid.clone(),
            is_blocked: false,
            current_plan: None,
            is_subscription_unpaid: false,
            requires_sso: false,
        });
        auth.set_user_global_permissions(
            &uid,
            UserGlobalAccessPermission {
                project_ids: vec![pid.clone()],
                global_permissions: vec!["CurrentUser".into(), "User".into()],
            },
        );
        auth.set_user_tenant_permissions(
            &uid,
            &pid,
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
            vec![Uuid::new_v4().to_string()],
        );
        let tok_u = auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.clone(),
            session_id: Some("sess-u".into()),
            is_master_admin: true,
            exp: None,
        })?;

        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        ));
        let mut h = HeaderMap::new();
        h.insert("authorization", format!("Bearer {tok_u}").parse()?);
        h.insert("tenantid", pid.parse()?);

        // 1. reset_api_key
        let rk = reset_api_key(
            State(state.clone()),
            Path(key_id.clone()),
            h.clone(),
            Query(HashMap::new()),
        )
        .await?;
        assert_eq!(rk.status(), StatusCode::OK);
        assert!(reset_api_key(
            State(state.clone()),
            Path(Uuid::new_v4().to_string()),
            h.clone(),
            Query(HashMap::new()),
        )
        .await
        .is_err());

        // 2. telegram_verification_info (400 when bot unconfigured, 200 when configured) + resend
        assert!(telegram_verification_info(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"itemId": tg_id}).to_string()),
        )
        .await
        .is_err());
        store
            .set_global_config(GlobalConfigState {
                telegram_bot_username: Some("@OneUptimeBot".into()),
                ..GlobalConfigState::default()
            })
            .await?;
        let tg_info = telegram_verification_info(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"itemId": tg_id}).to_string()),
        )
        .await?;
        assert_eq!(tg_info.0["isVerified"], false);
        assert_eq!(tg_info.0["telegramBotUsername"], "OneUptimeBot");
        assert!(telegram_verification_info(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from("{}"),
        )
        .await
        .is_err());

        let tg_resend = telegram_resend_verification_code(
            State(state.clone()),
            ClientPeer(None),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"itemId": tg_id}).to_string()),
        )
        .await?;
        assert_eq!(tg_resend.0["sent"], true);

        // 3. Testable channels: slack, teams, mattermost, webhook
        assert_eq!(
            test_slack_channel(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(json!({"itemId": ch_slack}).to_string()),
            )
            .await?
            .0["sent"],
            true
        );
        assert_eq!(
            test_microsoft_teams_channel(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(json!({"itemId": ch_teams}).to_string()),
            )
            .await?
            .0["sent"],
            true
        );
        assert_eq!(
            test_mattermost_channel(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(json!({"itemId": ch_mm}).to_string()),
            )
            .await?
            .0["sent"],
            true
        );
        assert_eq!(
            test_webhook_channel(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(json!({"itemId": ch_wh}).to_string()),
            )
            .await?
            .0["sent"],
            true
        );

        // 4. Push register (disabled error, bad platform, new iOS device with sound/volume, dedupe, renewal via previousDeviceToken, web device)
        store
            .set_global_config(GlobalConfigState {
                disable_push_notifications: true,
                ..GlobalConfigState::default()
            })
            .await?;
        assert!(push_register(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"deviceToken": "ExponentPushToken[abc]"}).to_string()),
        )
        .await
        .is_err());
        store
            .set_global_config(GlobalConfigState::default())
            .await?;

        assert!(push_register(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"deviceToken": "tok-1", "deviceType": "pager"}).to_string()),
        )
        .await
        .is_err());

        let reg1 = push_register(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({
                    "projectId": {"value": pid},
                    "deviceToken": "ExponentPushToken[tok1]",
                    "deviceType": "ios",
                    "deviceName": "iPhone 16",
                    "isCriticalAlertEnabled": "true",
                    "criticalAlertSound": "siren",
                    "criticalAlertVolume": 80
                })
                .to_string(),
            ),
        )
        .await?;
        let dev_id = reg1.0["deviceId"].as_str().ok_or("deviceId")?.to_string();
        assert_eq!(reg1.0["alreadyRegistered"], false);

        // Deduplicate existing token
        let reg_dup = push_register(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({
                    "deviceToken": "ExponentPushToken[tok1]",
                    "deviceType": "ios",
                    "isCriticalAlertEnabled": false
                })
                .to_string(),
            ),
        )
        .await?;
        assert_eq!(reg_dup.0["alreadyRegistered"], true);

        // Renew via previousDeviceToken
        let reg_renew = push_register(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({
                    "deviceToken": "ExponentPushToken[tok2]",
                    "previousDeviceToken": "ExponentPushToken[tok1]",
                    "deviceType": "ios",
                    "isCriticalAlertEnabled": true
                })
                .to_string(),
            ),
        )
        .await?;
        assert_eq!(reg_renew.0["deviceId"], dev_id);

        // 5. push_subscription_change (by deviceId, by oldDeviceToken, error cases)
        assert!(push_subscription_change(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"deviceId": dev_id}).to_string()),
        )
        .await
        .is_err());
        assert_eq!(
            push_subscription_change(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(
                    json!({"deviceId": dev_id, "newDeviceToken": "ExponentPushToken[tok3]"})
                        .to_string()
                ),
            )
            .await?
            .0["updated"],
            true
        );
        assert_eq!(
            push_subscription_change(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(
                    json!({"oldDeviceToken": "ExponentPushToken[tok3]", "newDeviceToken": "ExponentPushToken[tok4]"})
                        .to_string()
                ),
            )
            .await?
            .0["updated"],
            true
        );

        // 6. push_test_notification, push_critical_alerts, push_critical_alert_preferences, push_unverify/verify, push_unregister
        assert_eq!(
            push_test_notification(
                State(state.clone()),
                Path(dev_id.clone()),
                h.clone(),
                Query(HashMap::new()),
            )
            .await?
            .0["sent"],
            true
        );
        assert!(push_critical_alerts(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"isEnabled": 123}).to_string()),
        )
        .await
        .is_err());
        assert_eq!(
            push_critical_alerts(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(
                    json!({"isEnabled": true, "deviceToken": "ExponentPushToken[tok4]"})
                        .to_string()
                ),
            )
            .await?
            .0["devicesUpdated"],
            1
        );
        assert!(push_critical_alert_preferences(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"sound": "bogus"}).to_string()),
        )
        .await
        .is_err());
        assert!(push_critical_alert_preferences(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({"volume": 5}).to_string()),
        )
        .await
        .is_err());
        assert!(push_critical_alert_preferences(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(json!({}).to_string()),
        )
        .await
        .is_err());
        let prefs_res = push_critical_alert_preferences(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from(
                json!({"sound": "klaxon", "volume": 90, "deviceId": dev_id}).to_string(),
            ),
        )
        .await?;
        assert_eq!(prefs_res.0["success"], true);
        assert_eq!(prefs_res.0["criticalAlertSound"], "klaxon");
        assert_eq!(prefs_res.0["criticalAlertVolume"], 90);
        assert_eq!(prefs_res.0["devicesUpdated"], 1);

        assert_eq!(
            push_unverify(
                State(state.clone()),
                Path(dev_id.clone()),
                h.clone(),
                Query(HashMap::new()),
            )
            .await?
            .0["isVerified"],
            false
        );
        assert_eq!(
            push_verify(
                State(state.clone()),
                Path(dev_id.clone()),
                h.clone(),
                Query(HashMap::new()),
            )
            .await?
            .0["isVerified"],
            true
        );
        assert!(push_unregister(
            State(state.clone()),
            h.clone(),
            Query(HashMap::new()),
            Bytes::from("{}"),
        )
        .await
        .is_err());
        assert_eq!(
            push_unregister(
                State(state.clone()),
                h.clone(),
                Query(HashMap::new()),
                Bytes::from(json!({"deviceToken": "ExponentPushToken[tok4]"}).to_string()),
            )
            .await?
            .0["unregistered"],
            true
        );
        Ok(())
    }
}
