use ou_auth::set_up_problems::{
    set_up_problem_words, CALL_NOT_SET_UP, EMAIL_NOT_SET_UP, PUSH_TURNED_OFF, SMS_NOT_SET_UP,
};
use ou_notifications::sending_entry::recipient_refusals;

use super::*;

// ============================================================================
// GlobalConfigAPI
// ============================================================================

/// Anybody's, signed in or not (Node's `GlobalConfigAPI.buildVarsResponse`):
/// the switches the pages follow, and whether the server can send email, or
/// SMS and calls (combining stored channel configuration with
/// `serverSendingHealth` read by `PgCoreStore::get_global_config`). Never the
/// version the server runs: Node tells it to master admins alone, since it
/// says which published security issues the server still has. Projects choose
/// their call voice only on a self-hosted server whose master admin, or whose
/// environment, let them (`ProjectCallVoice.areOffered`).
pub(super) async fn global_config_vars(
    State(state): State<Arc<CoreDomainState>>,
) -> Result<Json<Value>, DomainError> {
    let cfg = state.store.get_global_config().await?;
    let can_choose_voice = projects_choose_call_voice(
        Some(cfg.let_projects_choose_call_voice),
        state.config.billing_enabled,
    );
    Ok(Json(json!({
        "disableUserProjectCreation": cfg.disable_user_project_creation,
        "disablePushNotifications": cfg.disable_push_notifications,
        "canSendEmail": cfg.email_configured,
        "canSendSmsOrCall": cfg.twilio_configured,
        "canProjectsChooseCallVoice": can_choose_voice,
    })))
}

/// Builds one channel status entry matching Node's `ServerChannelStatus`.
/// A stored entry's text, when it says something.
pub(super) fn entry_text<'a>(entry: Option<&'a Map<String, Value>>, key: &str) -> Option<&'a str> {
    entry
        .and_then(|entry| entry.get(key))
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
}

/// Since when a channel fails, and why (`ServerSendingStatusUtil.getFailure`): its sends
/// refused - or, while they go out, its credentials refused when they were last checked
/// (#12949), or the messages they sent not delivered (#12936), which the words tell apart. A
/// send refused says more, and is said first.
pub(super) struct ChannelFailure<'a> {
    pub(super) failing_since: Option<&'a str>,
    pub(super) last_failure: Option<&'a str>,
    pub(super) is_undelivered: bool,
    pub(super) is_credentials_refused: bool,
}

pub(super) fn channel_failure(entry: Option<&Map<String, Value>>) -> ChannelFailure<'_> {
    let failing_since = entry_text(entry, "failingSince");
    let delivery_failing_since = entry_text(entry, "deliveryFailingSince");
    let credentials_problem = entry_text(entry, "credentialsProblem");
    if failing_since.is_some()
        || (delivery_failing_since.is_none() && credentials_problem.is_none())
    {
        return ChannelFailure {
            failing_since,
            last_failure: entry_text(entry, "lastFailure"),
            is_undelivered: false,
            is_credentials_refused: false,
        };
    }
    if credentials_problem.is_some() {
        return ChannelFailure {
            failing_since: entry_text(entry, "credentialsFailingSince")
                .or_else(|| entry_text(entry, "credentialsCheckedAt")),
            last_failure: credentials_problem,
            is_undelivered: false,
            is_credentials_refused: true,
        };
    }
    ChannelFailure {
        failing_since: delivery_failing_since,
        last_failure: entry_text(entry, "lastDeliveryFailure"),
        is_undelivered: true,
        is_credentials_refused: false,
    }
}

/// Whether a channel fails (`ServerSendingStatusUtil.getState`): its sends fail, the messages
/// it sent are not delivered, or the provider refused its credentials when they were last
/// checked.
pub(crate) fn is_channel_failing(entry: Option<&Map<String, Value>>) -> bool {
    ["failingSince", "deliveryFailingSince", "credentialsProblem"]
        .into_iter()
        .any(|key| entry_text(entry, key).is_some())
}

/// Where one of the server's channels stands, as a master admin reads it
/// (`ServerSendingStatusUtil.getStatus`).
pub(super) fn build_server_channel_status(
    channel: &str,
    configured: bool,
    set_up_problem: Option<&str>,
    health: Option<&Value>,
) -> Value {
    let entry = health
        .and_then(|h| h.get(channel))
        .and_then(Value::as_object);
    let last_worked_at =
        entry_text(entry, "lastWorkedAt").or_else(|| entry_text(entry, "lastSucceededAt"));
    let failure = channel_failure(entry);
    let is_set_up = configured && set_up_problem.is_none();
    let (state, problem) = if !is_set_up {
        (
            "not-set-up",
            set_up_problem.or(match channel {
                "email" => Some(EMAIL_NOT_SET_UP),
                "sms" => Some(SMS_NOT_SET_UP),
                "call" => Some(CALL_NOT_SET_UP),
                "push" => Some(PUSH_TURNED_OFF),
                _ => Some("Not set up."),
            }),
        )
    } else if is_channel_failing(entry) {
        ("failing", None)
    } else if last_worked_at.is_some() {
        ("working", None)
    } else {
        ("untested", None)
    };
    let is_failing = state == "failing";
    let mut status = Map::new();
    status.insert("channel".to_string(), json!(channel));
    status.insert("state".to_string(), json!(state));
    status.insert("hasWorked".to_string(), json!(last_worked_at.is_some()));
    status.insert("lastWorkedAt".to_string(), json!(last_worked_at));
    status.insert(
        "failingSince".to_string(),
        json!(failure.failing_since.filter(|_| is_failing)),
    );
    status.insert(
        "lastFailure".to_string(),
        json!(failure.last_failure.filter(|_| is_failing)),
    );
    status.insert("setUpProblem".to_string(), json!(problem));
    // For a page to say it in its reader's language.
    if let Some(words) = problem.and_then(set_up_problem_words) {
        status.insert("setUpProblemWords".to_string(), words);
    }
    if is_failing && failure.is_undelivered {
        status.insert("isUndelivered".to_string(), json!(true));
    }
    // When the credentials were last checked, and what was found (#12949).
    if let (true, Some(checked_at)) = (is_set_up, entry_text(entry, "credentialsCheckedAt")) {
        status.insert("credentialsCheckedAt".to_string(), json!(checked_at));
        if let (Some(unchecked), None) = (
            entry_text(entry, "credentialsUnchecked"),
            entry_text(entry, "credentialsProblem"),
        ) {
            status.insert("credentialsUnchecked".to_string(), json!(unchecked));
        }
    }
    if is_failing && failure.is_credentials_refused {
        status.insert("isCredentialsRefused".to_string(), json!(true));
    }
    // Those a provider refused, or did not reach, while every other message goes out (#12941).
    let refusals = entry.map(recipient_refusals).unwrap_or_default();
    if is_set_up && !refusals.is_empty() {
        status.insert("recipientRefusals".to_string(), json!(refusals));
    }
    Value::Object(status)
}

/// Where the server's email, SMS, calls and push stand
/// (`ServerSendingStatus.getStatusesFrom`), as Settings > Emails and the server
/// setup checklist both read them.
pub(crate) struct ServerChannelStatuses {
    pub(crate) email: Value,
    pub(crate) sms: Value,
    pub(crate) call: Value,
    pub(crate) push: Value,
}

/// Each of the server's own channels. Whether one is set up follows its
/// set-up problem alone, as Node's `ServerSendingStatus.getStatusFrom` decided
/// it: `email_configured` and `twilio_configured` say whether the server can
/// send, which a channel set up but refused before it ever sent cannot. That
/// channel is failing, in the provider's words, never "not set up".
pub(crate) fn server_channel_statuses(cfg: &GlobalConfigState) -> ServerChannelStatuses {
    let health = cfg.server_sending_health.as_ref();
    ServerChannelStatuses {
        email: build_server_channel_status(
            "email",
            true,
            cfg.email_set_up_problem.as_deref(),
            health,
        ),
        sms: build_server_channel_status("sms", true, cfg.sms_set_up_problem.as_deref(), health),
        call: build_server_channel_status("call", true, cfg.call_set_up_problem.as_deref(), health),
        push: build_server_channel_status(
            "push",
            !cfg.disable_push_notifications,
            cfg.disable_push_notifications.then_some(PUSH_TURNED_OFF),
            health,
        ),
    }
}

pub(super) async fn global_config_sending_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let ServerChannelStatuses {
        email,
        sms,
        call,
        push,
    } = server_channel_statuses(&cfg);
    // What OneUptime Health found in the Workers' latest check, counted from
    // the answer they keep (#12790, `readInstallationHealthCounts`): the
    // banner on a master admin's pages, the count beside OneUptime Health,
    // and where /admin lands. None when no check of the last 15 minutes is kept.
    let health = match state.cache.as_deref() {
        Some(cache) => {
            let now =
                chrono::DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
            ou_admin::stored_answer::read_health_finding_counts(cache, now).await
        }
        None => None,
    };
    // The global probes, and how many report (`getGlobalProbesStatus`): none
    // while there is none, or where they are not read.
    let global_probes = match state.store.pg_pool() {
        Some(pool) => crate::setup_checklist::read_global_probes(pool)
            .await
            .unwrap_or_else(|err| {
                tracing::warn!(error = %err, "Could not read the global probes for the sending status.");
                None
            }),
        None => None,
    };
    Ok(Json(json!({
        "channels": [email, sms, call, push],
        "globalProbes": global_probes.map(crate::setup_checklist::GlobalProbesStatus::to_json),
        "health": health,
        "emailConfigured": cfg.email_configured,
        "twilioConfigured": cfg.twilio_configured,
    })))
}

pub(super) async fn global_config_messaging_channel_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let health = cfg.server_sending_health.as_ref();
    // `ServerSendingStatus.getExtendedChannelStatusFrom`, as the route answers it.
    let extended = [
        ("whatsapp", cfg.whatsapp_set_up),
        ("telegram", cfg.telegram_set_up),
    ]
    .into_iter()
    .map(|(ch, is_set_up)| {
        let entry = health.and_then(|h| h.get(ch)).and_then(Value::as_object);
        let last_worked =
            entry_text(entry, "lastSucceededAt").or_else(|| entry_text(entry, "lastWorkedAt"));
        let failure = channel_failure(entry);
        let state_str = if !is_set_up {
            "not-set-up"
        } else if is_channel_failing(entry) {
            "failing"
        } else if last_worked.is_some() {
            "working"
        } else {
            "untested"
        };
        json!({
            "channel": ch,
            "state": state_str,
            "lastWorkedAt": last_worked,
            "failingSince": failure.failing_since,
            "lastFailure": failure.last_failure,
            // The last check of its credentials (#12949).
            "credentialsCheckedAt": entry_text(entry, "credentialsCheckedAt").filter(|_| is_set_up),
            "credentialsUnchecked": entry_text(entry, "credentialsUnchecked")
                .filter(|_| is_set_up && entry_text(entry, "credentialsProblem").is_none()),
            "isCredentialsRefused": state_str == "failing" && failure.is_credentials_refused,
        })
    })
    .collect::<Vec<_>>();
    Ok(no_cache_json(json!({
        "channels": extended,
        "email": cfg.email_configured,
        "sms": cfg.twilio_configured,
        "call": cfg.twilio_configured,
    })))
}

pub(super) const SERVER_EMAIL_LOG_PAGE_SIZE: u32 = 25;
pub(super) const MAX_SERVER_EMAIL_LOG_SKIP: u32 = 100_000;

pub(super) async fn global_config_email_log(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_master_admin(&props)?;
    let failed_only = qp.get("failedOnly").is_some_and(|v| v == "true");
    let skip = qp
        .get("skip")
        .and_then(|v| v.parse::<u32>().ok())
        .map(|n| n.min(MAX_SERVER_EMAIL_LOG_SKIP))
        .unwrap_or(0);
    let (entries, has_more) = state
        .store
        .list_server_email_logs(failed_only, skip, SERVER_EMAIL_LOG_PAGE_SIZE)
        .await?;
    let retention_in_days = if state.config.billing_enabled { 3 } else { 30 };
    Ok(no_cache_json(json!({
        "entries": entries,
        "hasMore": has_more,
        "retentionInDays": retention_in_days,
    })))
}

pub(super) async fn global_config_sessions_without_sso(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Node's `UserSessionService.countPeopleSignedInWithoutSso`: distinct people
    // with at least one non-SSO session, master admins left out.
    let people_count = state.store.count_people_with_sessions_without_sso().await?;
    Ok(no_cache_json(json!({ "peopleCount": people_count })))
}

pub(super) async fn global_config_end_sessions_without_sso(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Refused until the server requires SSO: they would sign in again with
    // their password at once.
    if !state.store.get_global_config().await?.require_sso_for_login {
        return Err(DomainError::BadData(
            SIGN_OUT_WITHOUT_SSO_NEEDS_SSO_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let ended = state.store.end_sessions_without_sso().await?;
    Ok(Json(json!({ "sessionsEnded": ended })))
}

pub(super) async fn global_config_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let people_count = state
        .store
        .count_people_with_saved_sign_in_settings()
        .await?;
    Ok(no_cache_json(json!({ "peopleCount": people_count })))
}

pub(super) async fn global_config_clear_saved_sign_in_settings(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Refused until the server requires SSO: what they saved still signs
    // them in.
    if !state.store.get_global_config().await?.require_sso_for_login {
        return Err(DomainError::BadData(
            CLEAR_SAVED_SIGN_IN_SETTINGS_NEEDS_SSO_REQUIRED_MESSAGE.to_string(),
        ));
    }
    let covered = state
        .store
        .list_user_ids_with_saved_sign_in_settings()
        .await?;
    let clearer = sign_in_clearing::Clearer {
        user_id: props.user_id.clone().unwrap_or_default(),
        by: SignInSettingsClearedBy::ServerAdmin,
    };
    let people_cleared = sign_in_clearing::clear_people(&state, &covered, &clearer).await?;
    Ok(Json(json!({ "peopleCleared": people_cleared })))
}

pub(super) async fn global_config_setup_checklist(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin_or_master_api_key(&props)?;
    let answer = state
        .setup_checklist()
        .answer(props.user_id.as_deref())
        .await?;
    Ok(Json(answer))
}

pub(super) async fn global_config_setup_checklist_choice(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let check = payload
        .get("check")
        .or_else(|| payload.get("step"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| DomainError::BadData("Unknown setup checklist check.".to_string()))?;
    let allowed = crate::setup_checklist::allowed_setup_choice(check)
        .ok_or_else(|| DomainError::BadData("Unknown setup checklist check.".to_string()))?;
    let choice_val = payload.get("choice");
    let new_choice: Option<&str> = match choice_val {
        Some(Value::Null) => None,
        Some(Value::String(s)) => {
            if allowed != Some(s.as_str()) {
                return Err(DomainError::BadData(
                    "This choice cannot be made for this check.".to_string(),
                ));
            }
            Some(s.as_str())
        }
        _ => {
            return Err(DomainError::BadData(
                "This choice cannot be made for this check.".to_string(),
            ));
        }
    };

    let at = iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());
    state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            let mut raw = settings
                .server_setup_choices_raw
                .take()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let mut choices_obj = raw
                .get("choices")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            match new_choice {
                Some(kind) => {
                    settings
                        .setup_checklist_choices
                        .insert(check.to_string(), kind.to_string());
                    choices_obj.insert(
                        check.to_string(),
                        json!({
                            "kind": kind,
                            "at": at,
                            "byUserId": props.user_id,
                        }),
                    );
                }
                None => {
                    settings.setup_checklist_choices.remove(check);
                    choices_obj.remove(check);
                }
            }
            raw.insert("choices".to_string(), Value::Object(choices_obj));
            if !raw.contains_key("hiddenBy") {
                raw.insert("hiddenBy".to_string(), json!({}));
            }
            settings.server_setup_choices_raw = Some(Value::Object(raw));
            Ok(())
        })
        .await?;
    let answer = state
        .setup_checklist()
        .answer(props.user_id.as_deref())
        .await?;
    Ok(Json(answer))
}

pub(super) async fn global_config_setup_checklist_hide(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let user_id = props
        .user_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Sign in to hide the setup checklist.".to_string()))?;
    let hidden = payload
        .get("hidden")
        .and_then(Value::as_bool)
        .unwrap_or(true);
    let current = state.setup_checklist().answer(Some(&user_id)).await?;
    let open_required = current
        .get("openRequired")
        .cloned()
        .unwrap_or_else(|| json!([]));
    let at = iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());
    state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            let mut raw = settings
                .server_setup_choices_raw
                .take()
                .and_then(|v| v.as_object().cloned())
                .unwrap_or_default();
            let mut hidden_by = raw
                .get("hiddenBy")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            if hidden {
                hidden_by.insert(
                    user_id.clone(),
                    json!({
                        "at": at,
                        "openRequired": open_required,
                    }),
                );
            } else {
                hidden_by.remove(&user_id);
            }
            settings.setup_checklist_hidden = hidden;
            if !raw.contains_key("choices") {
                raw.insert("choices".to_string(), json!({}));
            }
            raw.insert("hiddenBy".to_string(), Value::Object(hidden_by));
            settings.server_setup_choices_raw = Some(Value::Object(raw));
            Ok(())
        })
        .await?;
    let answer = state.setup_checklist().answer(Some(&user_id)).await?;
    Ok(Json(answer))
}

pub(super) async fn global_config_retention_projects_reached(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    assert_master_admin(&props)?;
    let kind = qp.get("kind").map(String::as_str);
    let max_days = qp
        .get("maximumInDays")
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|d| *d > 0);
    let projects = state.store.list_projects().await?;
    if let (Some(kind @ ("Incident" | "Alert")), Some(maximum_in_days)) = (kind, max_days) {
        let count = projects
            .iter()
            .filter(|p| {
                let days = if kind == "Incident" {
                    p.retention.incident_days
                } else {
                    p.retention.alert_days
                };
                days == 0 || days > maximum_in_days
            })
            .count();
        return Ok(no_cache_json(json!({ "count": count })));
    }
    if qp.contains_key("kind") || qp.contains_key("maximumInDays") {
        return Err(DomainError::BadData(
            "Say which maximum to count projects for: the kind (Incident or Alert) and a maximum in days, one of the retention choices.".to_string(),
        ));
    }
    let reached = projects
        .iter()
        .filter(|p| p.retention.eligible_incidents > 0 || p.retention.eligible_alerts > 0)
        .count();
    Ok(no_cache_json(json!({
        "count": reached,
        "projectsReached": reached,
        "totalProjects": projects.len(),
    })))
}

/// `GET /global-config/twilio-environment` (Node's `GlobalConfigAPI`): whether environment
/// variables set the server's Twilio account and the voice of its calls, what they set and what
/// is wrong with them. The Admin Dashboard shows it in place of the saved account, without an
/// Edit button - master admins only.
pub(super) async fn global_config_twilio_environment(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(state.config.sending_environment.twilio.clone()))
}

/// `GET /global-config/email-environment`: likewise for the server's email settings, which the
/// `GLOBAL_EMAIL_` variables set - master admins only.
pub(super) async fn global_config_email_environment(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(state.config.sending_environment.email.clone()))
}

/// `GET /global-config/update-status` (Node's `GlobalConfigAPI`): whether,
/// and why, this installation should be upgraded, from what the daily update
/// check (`InstanceUpdate:CheckForNewVersion`) stored - master admins only.
/// The Admin Dashboard's footer, its "Check for updates" button and its
/// security advisories page read it. On OneUptime Cloud (billing on), which
/// is not told to upgrade itself, it reports no update.
pub(super) async fn global_config_update_status(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let is_self_hosted = !state.config.billing_enabled;
    let stored = if is_self_hosted {
        state.store.get_stored_update_check().await?
    } else {
        None
    };
    let status = ou_workers::update_check::build_update_status(
        &ou_workers::update_check::UpdateStatusInput {
            current_version: &state.config.server_version,
            is_update_check_disabled: state.config.update_check_disabled,
            is_self_hosted,
            channel: ou_workers::update_check::ReleaseChannel::followed(
                state.config.update_channel,
                is_self_hosted,
            ),
            stored: stored.as_ref(),
        },
    );
    Ok(Json(status.to_json()))
}

pub(super) async fn global_config_test_call_sms_gateway(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = if body.is_empty() {
        Map::new()
    } else {
        parse_json_object(&body)?
    };
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;

    // If `to` is supplied, require a non-blank string; `Check Gateway` in Admin Dashboard sends `{}`.
    let to: Option<String> = match payload.get("to") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim().to_string()),
        Some(_) => {
            return Err(DomainError::BadData(
                "Destination phone number 'to' is required.".to_string(),
            ));
        }
    };

    let explicit_provider = payload
        .get("provider")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let explicit_url = payload
        .get("url")
        .or_else(|| payload.get("baseUrl"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let explicit_secret = payload
        .get("secret")
        .or_else(|| payload.get("apiKey"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);

    let server = match explicit_url {
        Some(_) => ServerTelephonyConfig::default(),
        None => state.store.get_server_telephony().await?,
    };

    let is_sip_requested = explicit_provider.is_some_and(|p| {
        matches!(
            p.to_ascii_lowercase().as_str(),
            "sipvoicegateway" | "sip-voice-gateway" | "sip_voice_gateway" | "sip"
        )
    });
    let saved_sip_cfg = server
        .channel(true)
        .other()
        .filter(|c| c.kind == TelephonyProviderKind::SipVoiceGateway);

    if is_sip_requested || (explicit_url.is_none() && saved_sip_cfg.is_some()) {
        let sip_cfg = if let Some(url) = explicit_url {
            AlternativeProviderConfig {
                kind: TelephonyProviderKind::SipVoiceGateway,
                base_url: url,
                api_key: explicit_secret.unwrap_or_default(),
                sip_override: payload.get("sip").cloned(),
                custom_ca_pem: payload
                    .get("customCaPem")
                    .and_then(Value::as_str)
                    .map(str::to_string),
                reject_unauthorized: payload.get("rejectUnauthorized").and_then(Value::as_bool),
                ..AlternativeProviderConfig::default()
            }
        } else if let Some(saved) = saved_sip_cfg {
            saved.clone()
        } else {
            return Err(DomainError::BadData(
                "SIP Voice Gateway URL is required.".to_string(),
            ));
        };

        let dispatcher = AlternativeTelephonyDispatcher::new();
        return match dispatcher.test_sip_voice_gateway(&sip_cfg).await {
            Ok(result) => Ok(Json(json!({
                "ok": true,
                "provider": "SipVoiceGateway",
                "statusMessage": "Your SIP voice gateway answered the test request.",
                "result": result,
            }))),
            Err(err) => Ok(Json(json!({
                "ok": false,
                "provider": "SipVoiceGateway",
                "statusMessage": err.to_string(),
            }))),
        };
    }

    let gateway_pair: Option<(String, String)> = match explicit_url {
        Some(url) => Some((url, explicit_secret.unwrap_or_default())),
        None => server.any_gateway(),
    };

    let Some((gw_url, gw_secret)) = gateway_pair else {
        return Err(DomainError::BadData(
            "Call and SMS Gateway is not configured on this server. Save a gateway URL and secret first."
                .to_string(),
        ));
    };

    let event = match payload
        .get("event")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase())
        .as_deref()
    {
        Some("sms") => CallAndSmsGatewayEvent::Sms,
        Some("call") => CallAndSmsGatewayEvent::Call,
        _ => CallAndSmsGatewayEvent::Test,
    };

    let gw_payload = build_call_and_sms_gateway_payload(&GatewayPayloadInput {
        event,
        id: Uuid::new_v4().to_string(),
        sent_at: Utc::now(),
        to: to.clone(),
        message: "This is a test request from OneUptime to check your Call and SMS Gateway."
            .to_string(),
        is_sensitive: false,
        project: None,
        actions: None,
        in_language: None,
        status_callback_url: None,
    });
    let gw_client = CallAndSmsGatewayClient::new(gw_url, gw_secret);
    let outcome = gw_client.send(event, &gw_payload).await;
    let mut resp = Map::new();
    resp.insert("ok".to_string(), json!(outcome.delivered));
    resp.insert("delivered".to_string(), json!(outcome.delivered));
    resp.insert("statusMessage".to_string(), json!(outcome.message));
    resp.insert("responseStatusCode".to_string(), json!(outcome.status_code));
    if let Some(dest) = to {
        resp.insert("to".to_string(), json!(dest));
    }
    Ok(Json(Value::Object(resp)))
}

pub(super) async fn global_config_server_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    // Whom outage notifications reach now, and what each subject last told
    // (Node's `ServerAlertReachReader` and `ServerAlertToldReader`): each
    // `null` when it could not be read.
    Ok(Json(state.server_alert_tests.read_answer().await))
}

/// The Outage Notifications card's Send Test (Node's `ServerAlertTest.send`):
/// a test through every way master admins chose, answering for each whether
/// it took it and what the provider or the server said
/// (`ServerAlertTestAnswer`). The master admins' own email is tried on the
/// admin who pressed it alone. The alert destinations are tested one by one
/// (`.../destinations/test`), as Node tests them.
pub(super) async fn global_config_test_server_alerts(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let requester_email = match props.user_id.as_deref() {
        Some(user_id) => state
            .store
            .get_user(user_id)
            .await?
            .map(|user| user.email)
            .filter(|email| !email.trim().is_empty()),
        None => None,
    };
    let results = state
        .server_alert_tests
        .send_test(requester_email.as_deref())
        .await
        .map_err(DomainError::BadData)?;
    Ok(Json(test_answer(&results)))
}

/// A destination as the Admin Dashboard is shown it (Node's
/// `ServerAlertDestinationsUtil.toRow` and `getTarget`): never a secret, a
/// key or more of an address than a log keeps. PagerDuty and Opsgenie show
/// the events address they are sent to (the crate keeps no region, which
/// Node then reads as the US one), a project on this server its id, and
/// anything else its masked address.
pub(super) fn destination_row(destination: &ServerAlertDestination) -> Value {
    let target = match destination.kind.as_str() {
        "pagerDuty" => {
            let url = if destination.region.as_deref() == Some("eu") {
                "https://events.eu.pagerduty.com/v2/enqueue"
            } else {
                "https://events.pagerduty.com/v2/enqueue"
            };
            mask_webhook_address(url)
        }
        "opsgenie" => {
            let url = if destination.region.as_deref() == Some("eu") {
                "https://api.eu.opsgenie.com/v2/alerts"
            } else {
                "https://api.opsgenie.com/v2/alerts"
            };
            mask_webhook_address(url)
        }
        "projectOnThisServer" => destination.target.clone(),
        _ => mask_webhook_address(&destination.target),
    };
    json!({
        "id": destination.id,
        "kind": destination.kind,
        "name": destination.name,
        "target": target,
        "addedAt": destination.added_at,
    })
}

pub(super) async fn global_config_list_alert_destinations(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    let cfg = state.store.get_global_config().await?;
    let rows = destination_rows(&state, &cfg.server_alert_destinations).await;
    Ok(Json(json!({ "destinations": rows })))
}

/// The destinations as the card is shown them (Node's
/// `ServerAlertDestinationStore.toRows`): a project on this server by its
/// name, where it can be read.
pub(super) async fn destination_rows(
    state: &CoreDomainState,
    destinations: &[ServerAlertDestination],
) -> Vec<Value> {
    let mut rows = Vec::with_capacity(destinations.len());
    for destination in destinations {
        let mut row = destination_row(destination);
        if destination.kind == DestinationKind::ProjectOnThisServer.name()
            && is_valid_uuid(&destination.target)
        {
            if let Ok(Some(project)) = state.store.get_project(&destination.target).await {
                if !project.name.is_empty() {
                    row["target"] = Value::String(project.name);
                }
            }
        }
        rows.push(row);
    }
    rows
}

/// Adds what a master admin sent once it is checked, and answers the
/// destinations (Node's `ServerAlertDestinationStore.add`): the card's
/// `{ destination }`, refused with why in the card's words - a name, an
/// address that is a URL, a secret's length, Slack's and Teams' hosts, a
/// project that is one of this server's.
pub(super) async fn global_config_add_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let refuse_when_full = |settings: &GlobalConfigState| {
        if is_full(settings.server_alert_destinations.len()) {
            return Err(DomainError::BadData(problems::TOO_MANY.to_string()));
        }
        Ok(())
    };
    refuse_when_full(&state.store.get_global_config().await?)?;
    let added_at = chrono::DateTime::from_timestamp_millis(state.now_ms()).unwrap_or_else(Utc::now);
    let destination = destination_from_input(
        payload.get("destination"),
        &Uuid::new_v4().to_string(),
        added_at,
    );
    let problem = match destination.as_ref() {
        None => Some(problems::KIND),
        Some(destination) => match destination_problem(Some(destination))
            .or_else(|| destination_server_problem(destination))
        {
            Some(problem) => Some(problem),
            // A project that is one of this server's.
            None if destination.kind == DestinationKind::ProjectOnThisServer => state
                .store
                .get_project(&destination.project_id)
                .await?
                .is_none()
                .then_some(problems::PROJECT),
            None => None,
        },
    };
    let destination = match (problem, destination) {
        (None, Some(destination)) => destination,
        (problem, _) => {
            return Err(DomainError::BadData(
                problem.unwrap_or(problems::KIND).to_string(),
            ))
        }
    };
    // Kept as Node keeps it (`toStored`).
    let stored = Value::Array(vec![destination_to_stored(&destination)]).to_string();
    let added = crate::pg_store::parse_alert_destinations_json(&stored);
    let settings = state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            // Another admin may have added the last one meanwhile.
            refuse_when_full(settings)?;
            settings.server_alert_destinations.extend_from_slice(&added);
            Ok(())
        })
        .await?;
    let rows = destination_rows(&state, &settings.server_alert_destinations).await;
    Ok(Json(json!({ "destinations": rows })))
}

pub(super) async fn global_config_remove_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let id = read_destination_id(&payload)?;
    let mut removed = false;
    let settings = state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            let kept = &mut settings.server_alert_destinations;
            let before = kept.len();
            kept.retain(|d| d.id != id);
            removed = before != kept.len();
            Ok(())
        })
        .await?;
    let rows = destination_rows(&state, &settings.server_alert_destinations).await;
    Ok(Json(json!({
        "removed": removed,
        "id": id,
        "destinations": rows,
    })))
}

/// The alert destination a remove or a test names, by its id (Node's
/// `GlobalConfigAPI.readDestinationId`).
pub(super) fn read_destination_id(payload: &Map<String, Value>) -> Result<String, DomainError> {
    payload
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty())
        .map(str::to_string)
        .ok_or_else(|| DomainError::BadData("Name the alert destination by its id.".to_string()))
}

/// Sends one alert destination a test (Node's `ServerAlertDestinationSender.sendTest`):
/// the event it would be sent, resolved at once where it opens an incident,
/// answering whether it took it and what it said when not (`{ took, said }`).
pub(super) async fn global_config_test_alert_destination(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let id = read_destination_id(&payload)?;
    let cfg = state.store.get_global_config().await?;
    // Read as the job reads what is kept (`ServerAlertDestinationStore.find`).
    let stored = crate::pg_store::alert_destinations_to_stored_json(&cfg.server_alert_destinations)
        .map(Value::String);
    let destination = read_destinations(stored.as_ref())
        .into_iter()
        .find(|destination| destination.id == id)
        .ok_or_else(|| DomainError::BadData("This alert destination was removed.".to_string()))?;
    let result = state
        .server_alert_tests
        .send_destination_test(&destination)
        .await;
    Ok(Json(result.to_json()))
}

/// Builds Node's `ServerProductsAnswer` JSON (`toServerProductsAnswerJSON`).
pub(super) fn build_server_products_answer(cfg: &crate::state::GlobalConfigState) -> Value {
    let env = EnvSource::from_process_env().unwrap_or_default();
    let starting_text = env
        .get_non_empty(SERVER_PRODUCTS_ENV_VAR)
        .unwrap_or_default();
    let starting = parse_server_products_starting_value(&starting_text);
    let is_stopped = env
        .get_non_empty("DISABLE_TELEMETRY_INGESTION")
        .is_some_and(|v| v.eq_ignore_ascii_case("true"));

    let saved: Option<ServerProductsSettings> = cfg.saved_server_products();

    let switched_off: Vec<ProductKey> = saved
        .as_ref()
        .map(|s| s.off.clone())
        .unwrap_or_else(|| starting.off.clone());
    let off = server_products_off(saved.as_ref(), &starting.off, is_stopped);
    let should_suggest_stopping = !is_stopped
        && TELEMETRY_INGESTION_PRODUCTS
            .iter()
            .all(|p| off.contains_key(p));

    let mut off_json = Map::new();
    for product in ProductKey::ALL {
        if let Some(reason) = off.get(product) {
            off_json.insert(
                product.as_str().to_string(),
                Value::String(reason.as_str().to_string()),
            );
        }
    }
    let switched_off_json: Vec<Value> = switched_off
        .iter()
        .map(|p| Value::String(p.as_str().to_string()))
        .collect();
    let preset_json = preset_of(&switched_off)
        .map(|p| Value::String(p.as_str().to_string()))
        .unwrap_or(Value::Null);
    let source = if saved.is_some() {
        "saved"
    } else {
        "starting-value"
    };
    let changed_at = saved.as_ref().and_then(|s| s.changed_at.clone());

    json!({
        "off": Value::Object(off_json),
        "switchedOff": switched_off_json,
        "preset": preset_json,
        "source": source,
        "startingValue": starting_text.trim(),
        "startingValueUnknownNames": starting.unknown_names,
        "isTelemetryIngestionStopped": is_stopped,
        "shouldSuggestStoppingIngestion": should_suggest_stopping,
        "changedAt": changed_at,
    })
}

/// A master admin's, or the master API key's, as Node's
/// `isAuthorizedMasterAdminOrMasterApiKeyMiddleware` has it.
pub(super) async fn global_config_get_server_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin_or_master_api_key(&props)?;
    let cfg = state.store.get_global_config().await?;
    Ok(Json(build_server_products_answer(&cfg)))
}

pub(super) async fn global_config_set_server_products(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let asked = products_asked(&payload)?;
    let now_iso =
        iso_millis(state.now_ms()).unwrap_or_else(|| "2026-01-01T00:00:00.000Z".to_string());
    let settings = state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            let new_off = asked.off_after(settings);
            let off_strings: Vec<Value> = new_off
                .iter()
                .map(|p| Value::String(p.as_str().to_string()))
                .collect();
            settings.server_products_raw = Some(json!({
                "off": off_strings,
                "changedAt": now_iso,
                "changedByUserId": props.user_id,
            }));
            settings.server_products = switchable_products()
                .map(|p| (p.as_str().to_string(), !new_off.contains(&p)))
                .collect();
            Ok(())
        })
        .await?;
    Ok(Json(build_server_products_answer(&settings)))
}

/// What a master admin asks of the server's products: a preset, or one of them switched.
enum ProductsAsked {
    Preset(ServerProductsPreset),
    Switch { product: ProductKey, is_on: bool },
}

impl ProductsAsked {
    /// The products that are off once this is done, `settings` being what stands.
    fn off_after(&self, settings: &GlobalConfigState) -> Vec<ProductKey> {
        let (product, is_on) = match self {
            Self::Preset(preset) => return preset.off(),
            Self::Switch { product, is_on } => (*product, *is_on),
        };
        let saved = settings.saved_server_products().map(|saved| saved.off);
        let mut off = saved.unwrap_or_else(|| {
            let env = EnvSource::from_process_env().unwrap_or_default();
            let starting_text = env
                .get_non_empty(SERVER_PRODUCTS_ENV_VAR)
                .unwrap_or_default();
            parse_server_products_starting_value(&starting_text).off
        });
        off.retain(|p| *p != product);
        if !is_on {
            off.push(product);
        }
        switchable_products().filter(|p| off.contains(p)).collect()
    }
}

/// What `payload` asks for, refused with why in the card's words.
fn products_asked(payload: &Map<String, Value>) -> Result<ProductsAsked, DomainError> {
    if let Some(preset_val) = payload.get("preset") {
        let preset = preset_val
            .as_str()
            .and_then(ServerProductsPreset::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose a preset: monitoring-and-status-pages, incident-response or everything."
                        .to_string(),
                )
            })?;
        Ok(ProductsAsked::Preset(preset))
    } else if payload.contains_key("product") || payload.contains_key("isOn") {
        let product = payload
            .get("product")
            .and_then(Value::as_str)
            .and_then(ProductKey::parse)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Choose one of the products, by its key, such as logs or status-pages."
                        .to_string(),
                )
            })?;
        let is_on = payload
            .get("isOn")
            .and_then(Value::as_bool)
            .ok_or_else(|| {
                DomainError::BadData(
                    "Say whether to switch the product on: isOn must be true or false.".to_string(),
                )
            })?;
        if !product.is_switchable() {
            return Err(DomainError::BadData(
                "Users, Teams and Project Settings are always on: every project needs them to run itself.".to_string(),
            ));
        }
        Ok(ProductsAsked::Switch { product, is_on })
    } else {
        Err(DomainError::BadData(
            "Choose a preset or a product to switch.".to_string(),
        ))
    }
}

/// The server's master API key as a master admin reads it (Node's
/// `GET /global-config/master-api-key`): never the key itself.
pub(super) async fn global_config_get_master_api_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    Ok(Json(master_api_key_state(&state).await?))
}

/// A master admin makes a new master API key (Node's
/// `POST /global-config/master-api-key`), once their session confirmed it's
/// theirs: the key before it stops working at once. It is shown this once,
/// and kept as Node keeps it, hashed.
pub(super) async fn global_config_rotate_master_api_key(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_master_admin(&props)?;
    reauthentication::assert_session_confirmed(&state, &props).await?;
    let key = generate_random_secret_uuid();
    let hash = master_api_key_hash(&key, &state.config.encryption_secret);
    let now_ms = state.now_ms();
    state
        .store
        .change_global_config(&mut |settings: &mut GlobalConfigState| {
            settings.master_api_key_hash = Some(hash.clone());
            settings.master_api_key_hint = Some(secret_hint(&key));
            settings.is_master_api_key_enabled = true;
            settings.master_api_key_created_at_ms = Some(now_ms);
            settings.master_api_key_created_by_user_id = props.user_id.clone();
            Ok(())
        })
        .await?;
    let mut answer = master_api_key_state(&state).await?;
    answer["masterApiKey"] = Value::from(key);
    Ok(no_store_json(StatusCode::OK, answer))
}

/// Node's `toMasterApiKeyStateJSON(getMasterApiKeyState())`: whether a key
/// is set and on, when it was made and by whom, and its last characters.
pub(super) async fn master_api_key_state(state: &CoreDomainState) -> Result<Value, DomainError> {
    let cfg = state.store.get_global_config().await?;
    let is_set = cfg.master_api_key_hash.is_some_and(|hash| !hash.is_empty());
    let maker = cfg.master_api_key_created_by_user_id.filter(|_| is_set);
    let created_by_name = match maker {
        Some(user_id) => state
            .store
            .get_user(&user_id)
            .await?
            .and_then(|user| maker_name(&user)),
        None => None,
    };
    Ok(json!({
        "isSet": is_set,
        "isEnabled": cfg.is_master_api_key_enabled,
        "createdAt": cfg.master_api_key_created_at_ms.filter(|_| is_set).and_then(iso_millis),
        "createdByName": created_by_name,
        "hint": cfg.master_api_key_hint.filter(|hint| is_set && !hint.is_empty()),
    }))
}

/// What a master API key's maker is called: their name, else their email.
pub(super) fn maker_name(user: &UserRecord) -> Option<String> {
    [user.name.trim(), user.email.trim()]
        .into_iter()
        .find(|text| !text.is_empty())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::build_router;
    use crate::state::{
        CoreDomainConfig, CoreStore, GlobalConfigState, GlobalConfigStore, InMemoryCoreStore,
        ProjectRecord, ServerAlertDestination, UserRecord,
    };
    use axum::body::Body;
    use axum::http::{Method, Request};
    use axum::routing::post as axum_post;
    use axum::Router;
    use http_body_util::BodyExt as _;
    use ou_base_api::{AuthResolver, InMemoryAuthResolver, UserSessionClaims};
    use ou_cache::LocalCacheBackend;
    use tokio::net::TcpListener;
    use tower::ServiceExt as _;

    async fn call_json(
        app: &Router,
        method: Method,
        uri: &str,
        token: &str,
        body: Option<Value>,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let b = Request::builder()
            .method(method)
            .uri(uri)
            .header("authorization", format!("Bearer {token}"));
        let req = match body {
            Some(v) => b
                .header("content-type", "application/json")
                .body(Body::from(v.to_string()))?,
            None => b.body(Body::empty())?,
        };
        let resp = app.clone().oneshot(req).await?;
        let st = resp.status();
        let bytes = resp.into_body().collect().await?.to_bytes();
        let val = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
        Ok((st, val))
    }

    #[tokio::test]
    async fn global_config_server_products_master_api_key_and_gateway_test_routes_work(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let store = Arc::new(InMemoryCoreStore::new());
        let admin_id = Uuid::new_v4().to_string();
        let mut admin = UserRecord::new(&admin_id, "admin@example.com", "Admin One");
        admin.is_master_admin = true;
        assert_eq!(maker_name(&admin).as_deref(), Some("Admin One"));
        let email_only = UserRecord::new(Uuid::new_v4().to_string(), "only@example.com", "  ");
        assert_eq!(maker_name(&email_only).as_deref(), Some("only@example.com"));
        store.insert_user(admin);

        let resolver = Arc::new(InMemoryAuthResolver::new("gc-test-jwt"));
        let token = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: admin_id.clone(),
            session_id: Some("sess-admin".into()),
            is_master_admin: true,
            exp: None,
        })?;
        let state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&resolver) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        let app = build_router(Arc::new(state));

        // Server products: presets, bad preset, product toggle, unswitchable, bad inputs
        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/global-config/server-products",
            &token,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-products",
            &token,
            Some(json!({ "preset": "monitoring-and-status-pages" })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-products",
            &token,
            Some(json!({ "preset": "not-a-preset" })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-products",
            &token,
            Some(json!({ "product": "logs", "isOn": false })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-products",
            &token,
            Some(json!({ "product": "logs", "isOn": true })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        for bad in [
            json!({ "product": "not-a-product", "isOn": true }),
            json!({ "product": "logs", "isOn": "yes" }),
            json!({}),
        ] {
            let (st, _) = call_json(
                &app,
                Method::POST,
                "/api/global-config/server-products",
                &token,
                Some(bad),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST);
        }

        // Master API key state read
        let (st, mk) = call_json(
            &app,
            Method::GET,
            "/api/global-config/master-api-key",
            &token,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(mk["isSet"], false);

        // Call & SMS gateway test: unconfigured -> 400; SIP gateway & HTTP gateway against local Axum -> 200
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/call-and-sms-gateway/test",
            &token,
            Some(json!({ "to": "+15551234567" })),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let gw_app = Router::new().route(
            "/{*rest}",
            axum_post(|| async { (StatusCode::OK, r#"{"ok":true}"#) }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let gw_base = format!("http://{}", listener.local_addr()?);
        tokio::spawn(async move {
            let _ = axum::serve(listener, gw_app).await;
        });

        let (st, sip_res) = call_json(
            &app,
            Method::POST,
            "/api/global-config/call-and-sms-gateway/test",
            &token,
            Some(json!({
                "provider": "sip",
                "url": format!("{gw_base}/sip"),
                "secret": "sip-key",
                "to": "+15551234567"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{sip_res}");

        let (st, http_res) = call_json(
            &app,
            Method::POST,
            "/api/global-config/call-and-sms-gateway/test",
            &token,
            Some(json!({
                "url": format!("{gw_base}/hook"),
                "secret": "gw-secret",
                "event": "sms",
                "to": "+15551234567"
            })),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{http_res}");
        Ok(())
    }

    #[tokio::test]
    async fn global_config_channels_checklist_retention_destinations_and_helpers_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. Pure helpers: channel_failure, build_server_channel_status, destination_row, maker_name
        let cred_fail = json!({
            "email": {
                "credentialsProblem": "401 Unauthorized",
                "credentialsFailingSince": "2026-12-01T00:00:00Z",
                "credentialsCheckedAt": "2026-12-01T01:00:00Z"
            },
            "sms": {
                "deliveryFailingSince": "2026-12-01T00:00:00Z",
                "lastDeliveryFailure": "Carrier rejected",
                "credentialsCheckedAt": "2026-12-01T01:00:00Z",
                "credentialsUnchecked": "skipped"
            },
            "call": {
                "lastWorkedAt": "2026-12-01T00:00:00Z"
            }
        });
        let st_email = build_server_channel_status("email", true, None, Some(&cred_fail));
        assert_eq!(st_email["state"], "failing");
        assert_eq!(st_email["isCredentialsRefused"], true);
        let st_sms = build_server_channel_status("sms", true, None, Some(&cred_fail));
        assert_eq!(st_sms["state"], "failing");
        assert_eq!(st_sms["isUndelivered"], true);
        assert_eq!(st_sms["credentialsUnchecked"], "skipped");
        let st_call = build_server_channel_status("call", true, None, Some(&cred_fail));
        assert_eq!(st_call["state"], "working");
        let st_untested = build_server_channel_status("push", true, None, None);
        assert_eq!(st_untested["state"], "untested");
        for ch in ["email", "sms", "call", "push", "other"] {
            assert_eq!(
                build_server_channel_status(ch, false, None, None)["state"],
                "not-set-up"
            );
        }

        let pd_eu = destination_row(&ServerAlertDestination {
            id: "d1".into(),
            kind: "pagerDuty".into(),
            name: "PD EU".into(),
            target: "rk".into(),
            secret: None,
            key: Some("rk".into()),
            region: Some("eu".into()),
            on_call_policy_id: None,
            added_at: Some("2026-12-01T00:00:00Z".into()),
        });
        assert!(pd_eu["target"]
            .as_str()
            .unwrap_or("")
            .contains("events.eu.pagerduty.com"));
        let og_eu = destination_row(&ServerAlertDestination {
            id: "d2".into(),
            kind: "opsgenie".into(),
            name: "OG EU".into(),
            target: "ak".into(),
            secret: None,
            key: Some("ak".into()),
            region: Some("eu".into()),
            on_call_policy_id: None,
            added_at: Some("2026-12-01T00:00:00Z".into()),
        });
        assert!(og_eu["target"]
            .as_str()
            .unwrap_or("")
            .contains("api.eu.opsgenie.com"));
        assert_eq!(
            maker_name(&UserRecord::new("u1", "a@b.com", "")).as_deref(),
            Some("a@b.com")
        );
        assert_eq!(
            maker_name(&UserRecord::new("u2", "", "Alice")).as_deref(),
            Some("Alice")
        );
        assert_eq!(maker_name(&UserRecord::new("u3", "", "")), None);

        // 2. Routes via Router: sending_status, messaging_channel_status, update_status,
        //    setup_checklist choice/hide, retention_projects_reached, twilio/email_environment,
        //    alert destinations add/list/remove/test
        let store = Arc::new(InMemoryCoreStore::new());
        let auth = Arc::new(InMemoryAuthResolver::new("gc-cov-jwt"));
        let uid = Uuid::new_v4().to_string();
        let pid = Uuid::new_v4().to_string();
        let mut proj = ProjectRecord::new(&pid, "Alert Target Proj");
        proj.retention.incident_days = 180;
        proj.retention.alert_days = 30;
        proj.retention.eligible_incidents = 5;
        store.insert_project(proj);
        let mut admin = UserRecord::new(&uid, "adm@example.com", "Admin");
        admin.is_master_admin = true;
        store.insert_user(admin);

        store
            .set_global_config(GlobalConfigState {
                email_configured: true,
                twilio_configured: true,
                whatsapp_set_up: true,
                telegram_set_up: true,
                server_sending_health: Some(json!({
                    "whatsapp": { "failingSince": "2026-12-01T00:00:00Z", "lastFailure": "rate limit" },
                    "telegram": { "lastSucceededAt": "2026-12-01T00:00:00Z" }
                })),
                ..GlobalConfigState::default()
            })
            .await?;

        let tok_gc = auth.sign_user_jwt(&UserSessionClaims {
            user_id: uid.clone(),
            session_id: Some("sess-gc".into()),
            is_master_admin: true,
            exp: None,
        })?;

        let mut domain_state = CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::clone(&auth) as Arc<dyn AuthResolver>,
            Arc::clone(&store) as Arc<dyn CoreStore>,
        );
        domain_state.cache = Some(Arc::new(LocalCacheBackend::new(1000)));
        let app = build_router(Arc::new(domain_state));

        let (st, ss) = call_json(
            &app,
            Method::GET,
            "/api/global-config/sending-status",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(ss["emailConfigured"], true);

        let (st, mcs) = call_json(
            &app,
            Method::GET,
            "/api/global-config/messaging-channel-status",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{mcs}");

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/global-config/update-status",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, tw) = call_json(
            &app,
            Method::GET,
            "/api/global-config/twilio-environment",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(tw["isSetByEnvironment"], false);

        let (st, em) = call_json(
            &app,
            Method::GET,
            "/api/global-config/email-environment",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(em["isSetByEnvironment"], false);

        // Retention projects reached (with kind+max, invalid partial query, and summary)
        let (st, r1) = call_json(
            &app,
            Method::GET,
            "/api/global-config/resolved-record-retention/projects-reached?kind=Incident&maximumInDays=90",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r1["count"], 1);
        let (st, r2) = call_json(
            &app,
            Method::GET,
            "/api/global-config/resolved-record-retention/projects-reached?kind=Alert&maximumInDays=90",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r2["count"], 0);
        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/global-config/resolved-record-retention/projects-reached?kind=Invalid",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, r3) = call_json(
            &app,
            Method::GET,
            "/api/global-config/resolved-record-retention/projects-reached",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(r3["projectsReached"], 1);

        // Setup checklist choice (invalid, valid set, clear null) & hide/unhide
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/choice",
            &tok_gc,
            Some(json!({"check": "sms-and-calls", "choice": "bogus"})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/choice",
            &tok_gc,
            Some(json!({"check": "sms-and-calls", "choice": "skipped"})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/choice",
            &tok_gc,
            Some(json!({"check": "sms-and-calls", "choice": null})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/hide",
            &tok_gc,
            Some(json!({"hidden": true})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/setup-checklist/hide",
            &tok_gc,
            Some(json!({"hidden": false})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // Server alert destinations: add projectOnThisServer (missing -> 400, valid -> 200), list, test, remove
        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-alerts/destinations",
            &tok_gc,
            Some(json!({"destination": {"kind": "projectOnThisServer", "name": "Missing", "projectId": Uuid::new_v4()}})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, added) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-alerts/destinations",
            &tok_gc,
            Some(json!({"destination": {"kind": "projectOnThisServer", "name": "Ops", "projectId": pid}})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{added}");
        let dest_id = added["destinations"][0]["id"]
            .as_str()
            .ok_or("dest id")?
            .to_string();
        assert_eq!(added["destinations"][0]["target"], "Alert Target Proj");

        let (st, _) = call_json(
            &app,
            Method::GET,
            "/api/global-config/server-alerts/destinations",
            &tok_gc,
            None,
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-alerts/destinations/test",
            &tok_gc,
            Some(json!({"id": dest_id})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        let (st, rm) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-alerts/destinations/remove",
            &tok_gc,
            Some(json!({"id": dest_id})),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(rm["removed"], true);

        let (st, _) = call_json(
            &app,
            Method::POST,
            "/api/global-config/server-alerts/destinations/test",
            &tok_gc,
            Some(json!({"id": dest_id})),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        Ok(())
    }
}
