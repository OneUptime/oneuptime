//! Linking a person's Telegram chat to their notifications: the code they send OneUptime's bot
//! from it (`/user-telegram/...`, Node's `UserTelegramAPI` and `UserTelegramService`).
//!
//! The code is all it takes to link a chat, so it is shown to the row's owner alone, while they
//! are a member of its project and until a chat is linked, and is good for a short time.

use super::*;
use ou_notifications::telegram_updates::is_verification_token_expired;

/// Said until the server's administrator has given OneUptime a Telegram bot: a link without one
/// would open nothing.
const NO_TELEGRAM_BOT_MESSAGE: &str =
    "Telegram bot is not configured. Please contact your OneUptime administrator.";

const CODE_CHANGED_MESSAGE: &str =
    "The Telegram verification code changed in another request. Please refresh and try again.";

/// The Telegram row a request names, when it is the caller's own, in a project they are still a
/// member of. Any other is answered as one that does not exist: the answer never says whether an
/// id is somebody's.
async fn own_channel(
    state: &CoreDomainState,
    headers: &HeaderMap,
    props: &InteractionProps,
    payload: &Map<String, Value>,
    user: &str,
) -> Result<TelegramChannelRecord, DomainError> {
    let item = payload
        .get("itemId")
        .and_then(Value::as_str)
        .filter(|item| !item.trim().is_empty())
        .ok_or_else(|| DomainError::BadData(CHANNEL_NO_ITEM_MESSAGE.to_string()))?;
    let not_found = || DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string());
    let channel = state
        .store
        .get_telegram_channel(&parse_uuid(item, CHANNEL_NOT_FOUND_MESSAGE)?)
        .await?
        .filter(|channel| channel.user_id.eq_ignore_ascii_case(user))
        .ok_or_else(not_found)?;
    let is_member = state
        .store
        .is_active_project_member(&channel.project_id, user)
        .await?;
    if !is_member {
        return Err(not_found());
    }
    assert_project_standing_for_member(state, headers, props, &channel.project_id, user).await?;
    Ok(channel)
}

/// Gives a row that still waits for its chat a new code, in place of the one it was read with.
/// The bot may have linked a chat to it since, and another request may have given it a code its
/// person has sent already: neither is undone.
async fn renew_code(
    state: &CoreDomainState,
    channel: &TelegramChannelRecord,
) -> Result<String, DomainError> {
    if channel.is_verified {
        return Err(DomainError::BadData(
            CHANNEL_ALREADY_VERIFIED_MESSAGE.to_string(),
        ));
    }
    let code = mint_telegram_verification_token(state.now_ms());
    let is_renewed = state
        .store
        .replace_telegram_verification_token(&channel.id, &channel.verification_token, &code)
        .await?;
    if is_renewed {
        return Ok(code);
    }
    let now = state.store.get_telegram_channel(&channel.id).await?;
    Err(match now {
        None => DomainError::BadData(CHANNEL_NOT_FOUND_MESSAGE.to_string()),
        Some(now) if now.is_verified => {
            DomainError::BadData(CHANNEL_ALREADY_VERIFIED_MESSAGE.to_string())
        }
        Some(_) => DomainError::TooManyRequests(CODE_CHANGED_MESSAGE.to_string()),
    })
}

/// `POST /user-telegram/verification-info`: how a person links their chat - the bot, and the
/// code to send it. A code the bot no longer takes is replaced by one it does, and a row whose
/// chat is linked has none to show.
pub(super) async fn telegram_verification_info(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::new(),
        query,
        Some(payload.clone()),
    )
    .await?;
    let user = assert_authenticated_user(&props)?;
    let channel = own_channel(&state, &headers, &props, &payload, &user).await?;
    let settings = state.store.get_global_config().await?;
    let bot = settings
        .telegram_bot_username
        .as_deref()
        .map(|name| name.trim().trim_start_matches('@'))
        .filter(|name| !name.is_empty())
        .ok_or_else(|| DomainError::BadData(NO_TELEGRAM_BOT_MESSAGE.to_string()))?;
    let has_expired = is_verification_token_expired(
        &channel.verification_token,
        DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_default(),
        state.config.verification_code_expiry_minutes,
    );
    let code = if channel.is_verified {
        String::new()
    } else if has_expired {
        assert_credential_can_write(&props)?;
        renew_code(&state, &channel).await?
    } else {
        channel.verification_token
    };
    let info = build_telegram_verification_info(
        &channel.id,
        &code,
        Some(bot),
        channel.is_verified,
        Some(channel.chat_id).filter(|chat| !chat.is_empty()),
    );
    serde_json::to_value(info)
        .map(Json)
        .map_err(|error| DomainError::Internal(error.to_string()))
}

/// `POST /user-telegram/resend-verification-code`: a new code in place of the one shown, for a
/// person who fears somebody else saw it, or whose link would not open.
pub(super) async fn telegram_resend_verification_code(
    State(state): State<Arc<CoreDomainState>>,
    ClientPeer(peer): ClientPeer,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(
        &state,
        &headers,
        HashMap::new(),
        query,
        Some(payload.clone()),
    )
    .await?;
    let user = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;
    assert_within_verification_limit(
        &state,
        VerificationCodeRateLimitBucket::Resend,
        &payload,
        &user,
        &client_ip(&state, &headers, peer),
    )
    .await?;
    let channel = own_channel(&state, &headers, &props, &payload, &user).await?;
    // The code says when it was issued. One from the future has expired, and may be replaced at
    // once.
    let now_ms = state.now_ms();
    let issued = telegram_token_issued_at_ms(&channel.verification_token);
    assert_resend_cooldown_is_over(
        &state,
        issued.filter(|issued| *issued <= now_ms && !channel.is_verified),
        now_ms,
        "rotating the Telegram verification code",
    )?;
    renew_code(&state, &channel).await?;
    Ok(Json(json!({})))
}
