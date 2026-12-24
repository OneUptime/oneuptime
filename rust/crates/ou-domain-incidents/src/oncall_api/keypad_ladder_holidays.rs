//! `UserOnCallLogTimelineAPI`, `PagingLadderAPI`, and `HolidayCalendarAPI`.

use super::*;

// ============================================================================
// 9. UserOnCallLogTimelineAPI (DTMF keypad ack/escalate + web pages)
// ============================================================================

/// What a key press and a link's button post, as Express reads either body: a form - as
/// Twilio and a page's button send it, each value as posted - or JSON. Only text values
/// count; any other body is no fields at all.
pub(super) fn posted_params(headers: &HeaderMap, body: &[u8]) -> Vec<(String, String)> {
    let is_form = headers
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| {
            value
                .trim_start()
                .to_ascii_lowercase()
                .starts_with("application/x-www-form-urlencoded")
        });
    if is_form {
        return url::form_urlencoded::parse(body)
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
    }
    let Ok(Value::Object(object)) = serde_json::from_slice::<Value>(body) else {
        return Vec::new();
    };
    object
        .into_iter()
        .filter_map(|(name, value)| match value {
            Value::String(text) => Some((name, text)),
            _ => None,
        })
        .collect()
}

/// The fields a page's form or a JSON body posted, the first value of each.
pub(super) fn posted_fields(headers: &HeaderMap, body: &[u8]) -> HashMap<String, String> {
    let mut fields = HashMap::new();
    for (name, value) in posted_params(headers, body) {
        fields.entry(name).or_insert(value);
    }
    fields
}

/// `POST /user-notification-log-timeline/call/gather-input/:itemId`: the key a person
/// pressed on an on-call call, as Twilio posts it.
///
/// It takes a key only with a call token this server signed, on a request Twilio signed with
/// the auth token of the account that placed the call, and only when that call token names
/// this notification (`call_keypad::answer_keypad_press`).
pub(super) async fn timeline_call_gather_input(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    OriginalUri(uri): OriginalUri,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let press = KeypadPress {
        item_id,
        original_url: uri
            .path_and_query()
            .map_or("", |path| path.as_str())
            .to_string(),
        params: posted_params(&headers, &body),
        headers,
    };
    Ok(answer_keypad_press(&state, &press).await?.into_response())
}

/// `GET .../acknowledge-page/:itemId` and `GET .../acknowledge/:itemId`: the branded HTML page
/// a message's Acknowledge link opens, with its `pageToken` (`link_pages::render_acknowledge_page`,
/// `#13876`).
pub(super) async fn timeline_acknowledge_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let token = query.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    render_acknowledge_page(&state, &item_id, token).await
}

/// `POST .../acknowledge/:itemId`: the Acknowledge (or observer Mark as seen) button.
/// Validates `pageToken`, uses atomic CAS, and returns a branded HTML confirmation page for
/// browser form posts (or JSON for JSON API clients, `#13876`).
pub(super) async fn timeline_acknowledge(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let fields = posted_fields(&headers, &body);
    handle_acknowledge_post(&state, &item_id, &headers, &fields).await
}

/// `GET .../pass-on-page/:itemId`: the branded HTML page a message's Escalate link opens, with
/// escalation level choices, warnings, record details, and an Acknowledge-instead form (`#13876`).
pub(super) async fn timeline_pass_on_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    Query(query): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let token = query.get(PAGE_LINK_TOKEN_PARAM).map(String::as_str);
    render_pass_on_page(&state, &item_id, token).await
}

/// `POST .../pass-on/:itemId`: the Escalate button, to the level `targetEscalationRuleId`
/// names or the next. Validates `pageToken` and returns a branded HTML confirmation page for
/// browser form posts (or JSON for JSON API clients, `#13876`).
pub(super) async fn timeline_pass_on(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let fields = posted_fields(&headers, &body);
    handle_pass_on_post(&state, &item_id, &headers, &fields).await
}

/// `POST /custom-notification-channel/page/:notificationId/:action?token=`: what a custom
/// channel's service asks of the page it was sent - acknowledge, escalate or resolve - as the
/// person it paged, with the token of that notification's action links, in the address or the
/// body (`CustomNotificationChannelAPI`, `CustomChannelActions.act`). Answered with `action`,
/// `result` and `message`, never kept by a cache.
pub(super) async fn custom_channel_page_action(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((notification_id, action)): Path<(String, String)>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, DomainError> {
    let token = query
        .get(custom_channel_actions::CUSTOM_CHANNEL_ACTION_TOKEN_PARAM)
        .filter(|token| !token.is_empty())
        .cloned()
        .or_else(|| {
            posted_fields(&headers, &body)
                .remove(custom_channel_actions::CUSTOM_CHANNEL_ACTION_TOKEN_PARAM)
        });
    let answer =
        custom_channel_actions::act(&state, &notification_id, &action, token.as_deref()).await?;
    let mut response = Json(answer.to_json()).into_response();
    crate::state::apply_no_cache_headers(&mut response);
    Ok(response)
}

// ============================================================================
// 10. PagingLadderAPI
// ============================================================================

pub(super) const MAX_PAGING_LADDER_DEFAULT_MEMBERS: usize = 100;
pub(super) const MAX_PAGING_LADDER_WAIT_MINUTES: u32 = 24 * 60;
pub(super) const PAGING_LADDER_DEFAULT_SKIPPED_MESSAGE: &str = "Skipped: they have verified none of the ways the default ladder uses, so their own rules stay as they are.";
/// What an administrator reads of somebody whose ladder failed for a reason that is the server's.
pub(super) const PAGING_LADDER_DEFAULT_FAILED_MESSAGE: &str = "The default ladder could not be applied to this member. Try again, or open their How to Reach Me.";
pub(super) const VALID_REPEAT_MINUTES: &[u32] = &[0, 1, 2, 3, 5, 10, 15, 30];

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct ApplyDefaultLadderRequest {
    #[serde(default)]
    user_ids: Option<Vec<String>>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PagingLadderApplyStepInput {
    /// Dashboard sends `methodColumn` (`"userPushId"`, `"userSmsId"`, ...).
    #[serde(default)]
    method_column: Option<String>,
    /// Legacy callers send `methodType` (`"Push"`, `"SMS"`, ...).
    #[serde(default)]
    method_type: Option<String>,
    #[serde(default)]
    method_id: Option<String>,
    /// Dashboard sends `notifyAfterMinutes`; legacy callers send `startAfterMinutes`.
    #[serde(default, alias = "startAfterMinutes")]
    notify_after_minutes: Option<u32>,
    #[serde(default)]
    push_notification_level: Option<String>,
    #[serde(default)]
    repeat_every_minutes: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PagingLadderKeepCardInput {
    rule_type: String,
    severity_id: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PagingLadderApplyRequest {
    steps: Vec<PagingLadderApplyStepInput>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    keep_cards: Vec<PagingLadderKeepCardInput>,
}

pub(super) fn describe_channels_sentence(channels: &[String]) -> String {
    let display: Vec<&str> = channels
        .iter()
        .map(|c| match c.as_str() {
            "Call" => "phone call",
            "Email" => "email",
            "Push" => "push notification",
            "Webhook" => "webhook",
            other => other,
        })
        .collect();
    match display.as_slice() {
        [] => String::new(),
        [one] => (*one).to_string(),
        [init @ .., last] => format!("{} and {last}", init.join(", ")),
    }
}

/// Tells the audit log and the person of a ladder that somebody else saved for them
/// (`PagingLadderService.applyLadder`): an entry for each rule that changed, and one email however
/// many did. What people change of their own goes to neither.
async fn tell_ladder_change(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    caller_id: &str,
    user_id: &str,
    saved: &PagingLadderSaveResult,
) {
    let Some(action) = saved
        .action()
        .filter(|_| !caller_id.eq_ignore_ascii_case(user_id))
    else {
        return;
    };
    if let Some(audit_log) = state.audit_emitter() {
        let (actor_type, actor_id) = props.actor_attribution();
        let event = |operation: &str, rule_id: &str| AuditEvent {
            table_name: "UserNotificationRule".to_string(),
            operation: operation.to_string(),
            record_id: rule_id.to_string(),
            tenant_id: Some(project_id.to_string()),
            user_id: props.user_id.clone(),
            actor_type: actor_type.to_string(),
            actor_id: actor_id.clone(),
            api_key_name: props.api_key_name.clone(),
            mcp_client_name: props.mcp_client_name.clone(),
            workflow_name: props.workflow_name.clone(),
            workflow_run_as_audit: props.workflow_run_as_audit.clone(),
        };
        for change in &saved.changes {
            match change {
                PagingLadderRuleChange::Created { rule_id } => {
                    audit_log.emit_audit(event("create", rule_id)).await;
                }
                PagingLadderRuleChange::Updated {
                    rule_id,
                    before,
                    after,
                } => {
                    let update = AuditUpdate {
                        event: event("update", rule_id),
                        before: before.clone(),
                        after: after.clone(),
                        include_columns: Vec::new(),
                    };
                    audit_log.record_update(update).await;
                }
                PagingLadderRuleChange::Deleted { rule_id, rule } => {
                    let event = event("delete", rule_id);
                    audit_log.record_delete(event, rule.clone()).await;
                }
            }
        }
    }
    if let Err(err) = state
        .notification_dispatcher
        .dispatch_admin_notification_rule_change(project_id, caller_id, user_id, action)
        .await
    {
        tracing::warn!(
            error = %err,
            project_id,
            target_user_id = user_id,
            "could not send the email about a paging ladder an administrator changed"
        );
    }
}

/// What applying the default ladder did for one person (`PagingLadderDefaultMemberResult`).
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct DefaultLadderResult {
    user_id: String,
    outcome: &'static str,
    applied_steps: Vec<Value>,
    left_out_channels: Vec<String>,
    kept_channels: Vec<String>,
    changed_rule_count: usize,
    message: String,
}

impl DefaultLadderResult {
    /// Nothing of `user_id`'s was changed.
    fn unchanged(user_id: &str, outcome: &'static str, message: String) -> Self {
        Self {
            user_id: user_id.to_string(),
            outcome,
            applied_steps: Vec::new(),
            left_out_channels: Vec::new(),
            kept_channels: Vec::new(),
            changed_rule_count: 0,
            message,
        }
    }
}

/// The project's default ladder, and who applies it.
struct DefaultLadder<'a> {
    state: &'a IncidentsDomainState,
    props: &'a InteractionProps,
    project_id: &'a str,
    caller_id: &'a str,
    steps: Vec<PagingLadderSaveStep>,
    member_ids: HashSet<String>,
}

impl DefaultLadder<'_> {
    /// Gives `user_id` the steps of the default that they have a verified method for. Custom
    /// channels always stay, and the person's own other channels while one of the default's is
    /// left out (`PagingLadderService.applyDefaultLadder`).
    async fn apply_to(&self, user_id: &str) -> Result<DefaultLadderResult, DomainError> {
        if !self.member_ids.contains(user_id) {
            return Err(DomainError::BadData(
                "This person is not a member of this project.".to_string(),
            ));
        }
        let store = &self.state.oncall_store;
        let readiness = store.get_user_readiness(self.project_id, user_id).await?;
        let mut usable_by_channel: HashMap<String, Vec<String>> = HashMap::new();
        let mut verified_method_keys: HashSet<(String, String)> = HashSet::new();
        if let Some(profile) = readiness {
            for m in profile.methods {
                if !(m.is_verified || m.is_usable_unverified) {
                    continue;
                }
                let Some(ch) = canonical_page_channel(&m.method_type) else {
                    continue;
                };
                if ch == "Custom Channel" {
                    continue;
                }
                let mid = m.method_id.to_lowercase();
                if verified_method_keys.insert((ch.to_string(), mid.clone())) {
                    usable_by_channel
                        .entry(ch.to_string())
                        .or_default()
                        .push(mid);
                }
            }
        }

        let mut mapped_steps: Vec<PagingLadderSaveStep> = Vec::new();
        let mut applied_steps: Vec<Value> = Vec::new();
        let mut left_out_channels: Vec<String> = Vec::new();
        for step in &self.steps {
            let Some(ch) = canonical_page_channel(&step.method_type) else {
                continue;
            };
            let methods = usable_by_channel.get(ch).cloned().unwrap_or_default();
            if methods.is_empty() {
                if !left_out_channels.iter().any(|c| c == ch) {
                    left_out_channels.push(ch.to_string());
                }
                continue;
            }
            let mut applied = json!({
                "channel": ch,
                "notifyAfterMinutes": step.start_after_minutes,
            });
            if let Some(level) = &step.push_notification_level {
                applied["pushNotificationLevel"] = json!(level);
            }
            if let Some(minutes) = step.repeat_every_minutes {
                applied["repeatEveryMinutes"] = json!(minutes);
            }
            applied_steps.push(applied);
            for mid in methods {
                mapped_steps.push(PagingLadderSaveStep {
                    method_type: ch.to_string(),
                    method_id: Some(mid),
                    ..step.clone()
                });
            }
        }
        if applied_steps.is_empty() {
            let skipped = PAGING_LADDER_DEFAULT_SKIPPED_MESSAGE.to_string();
            return Ok(DefaultLadderResult {
                left_out_channels,
                ..DefaultLadderResult::unchanged(user_id, "Skipped", skipped)
            });
        }

        let is_of_default = |channel: &str| {
            let mut channels = self.steps.iter();
            channels.any(|step| canonical_page_channel(&step.method_type) == Some(channel))
        };
        let mut kept_channels: Vec<String> = Vec::new();
        for current in store
            .get_user_paging_ladder_steps(self.project_id, user_id)
            .await?
        {
            let Some(ch) = canonical_page_channel(&current.method_type) else {
                continue;
            };
            let keep = if ch == "Custom Channel" {
                true
            } else if !left_out_channels.is_empty() && !is_of_default(ch) {
                current.method_id.as_deref().is_none_or(|mid| {
                    verified_method_keys.contains(&(ch.to_string(), mid.to_lowercase()))
                })
            } else {
                false
            };
            if keep {
                if !kept_channels.iter().any(|c| c == ch) {
                    kept_channels.push(ch.to_string());
                }
                mapped_steps.push(PagingLadderSaveStep {
                    method_type: ch.to_string(),
                    ..current
                });
            }
        }

        let saved = store
            .apply_user_paging_ladder(self.project_id, user_id, &mapped_steps, &[])
            .await?;
        tell_ladder_change(
            self.state,
            self.props,
            self.project_id,
            self.caller_id,
            user_id,
            &saved,
        )
        .await;
        Ok(DefaultLadderResult {
            user_id: user_id.to_string(),
            outcome: "Applied",
            changed_rule_count: saved.changed_rule_count(),
            message: describe_applied_default(&left_out_channels, &kept_channels),
            applied_steps,
            left_out_channels,
            kept_channels,
        })
    }
}

/// What an administrator reads of somebody who got the default ladder
/// (`describePagingLadderDefaultResult`).
fn describe_applied_default(left_out_channels: &[String], kept_channels: &[String]) -> String {
    let mut sentences =
        vec!["Applied the default ladder to their rules for every severity.".to_string()];
    if !left_out_channels.is_empty() {
        let pronoun = if left_out_channels.len() == 1 {
            "it"
        } else {
            "them"
        };
        sentences.push(format!(
            "Left out {}: they have not verified {pronoun} yet.",
            describe_channels_sentence(left_out_channels)
        ));
    }
    let kept_own: Vec<String> = kept_channels
        .iter()
        .filter(|c| c.as_str() != "Custom Channel")
        .cloned()
        .collect();
    if !kept_own.is_empty() {
        sentences.push(format!(
            "Kept their own {} steps meanwhile.",
            describe_channels_sentence(&kept_own)
        ));
    }
    sentences.join(" ")
}

/// `POST /paging-ladder/apply-default`: applies the project's default paging ladder to the people
/// named in `userIds`, for its administrators. One after another and each on their own: somebody
/// it is refused or fails for never stops the rest, and is answered for in words of their own
/// (`PagingLadderService.applyDefaultLadderToMembers`).
pub(super) async fn paging_ladder_apply_default(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<ApplyDefaultLadderRequest>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    if !holds_any_permission(&props, &project_id, PAGING_LADDER_ADMIN_PERMS) {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to apply the project's default ladder to members."
                .to_string(),
        ));
    }

    let req = body.map(|b| b.0).unwrap_or_default();
    let Some(raw_ids) = req.user_ids else {
        return Err(DomainError::BadData(
            "Send the members to apply the default ladder to as userIds.".to_string(),
        ));
    };
    if raw_ids.is_empty() {
        return Err(DomainError::BadData(
            "Send the members to apply the default ladder to as userIds.".to_string(),
        ));
    }
    let mut target_user_ids: Vec<String> = Vec::new();
    let mut seen_ids: HashSet<String> = HashSet::new();
    for raw in raw_ids {
        let uid = parse_uuid(&raw, "userIds must be a list of project member IDs.")?;
        if seen_ids.insert(uid.clone()) {
            target_user_ids.push(uid);
        }
    }
    if target_user_ids.len() > MAX_PAGING_LADDER_DEFAULT_MEMBERS {
        return Err(DomainError::BadData(format!(
            "Apply the default ladder to at most {MAX_PAGING_LADDER_DEFAULT_MEMBERS} members at a time."
        )));
    }

    let default_steps = state
        .oncall_store
        .get_default_paging_ladder_steps(&project_id)
        .await?;
    if default_steps.is_empty() {
        return Err(DomainError::BadData(
            "This project has no default paging ladder yet. Set one in Project Settings, then try again."
                .to_string(),
        ));
    }

    let member_ids = state
        .oncall_store
        .find_project_member_ids(&project_id, &target_user_ids)
        .await?;
    let ladder = DefaultLadder {
        state: &state,
        props: &props,
        project_id: &project_id,
        caller_id: &caller_id,
        steps: default_steps,
        member_ids,
    };
    let mut results = Vec::with_capacity(target_user_ids.len());
    for user_id in target_user_ids {
        results.push(ladder.apply_to(&user_id).await.unwrap_or_else(|err| {
            let message = match err {
                DomainError::BadData(refusal) | DomainError::NotAuthorized(refusal) => refusal,
                err => {
                    tracing::error!(
                        error = %err,
                        project_id,
                        user_id,
                        "the default paging ladder could not be applied to a member"
                    );
                    PAGING_LADDER_DEFAULT_FAILED_MESSAGE.to_string()
                }
            };
            DefaultLadderResult::unchanged(&user_id, "Failed", message)
        }));
    }

    Ok(json_no_cache(&json!({ "results": results })))
}

pub(super) async fn paging_ladder_apply(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagingLadderApplyRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    if body.steps.is_empty() {
        return Err(DomainError::BadData(
            "Paging ladder must include at least one step.".to_string(),
        ));
    }
    let target_uid = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(
            raw,
            "The member to save a ladder for is not one OneUptime knows. Open their page under Users, then save again.",
        )?,
        None => caller_id.clone(),
    };
    if target_uid != caller_id {
        if !holds_any_permission(&props, &project_id, PAGING_LADDER_ADMIN_PERMS) {
            return Err(DomainError::NotAuthorized(
                PAGING_LADDER_NOT_ALLOWED.to_string(),
            ));
        }
        // R1: target user must be a member of this project (`UserNotificationRuleAdminService`).
        let members = state
            .oncall_store
            .find_project_member_ids(&project_id, std::slice::from_ref(&target_uid))
            .await?;
        if !members.contains(&target_uid.to_lowercase()) {
            return Err(DomainError::BadData(format!(
                "Cannot create a notification rule for user {target_uid} because they are not a member of this project."
            )));
        }
    }

    let mut save_steps: Vec<PagingLadderSaveStep> = Vec::with_capacity(body.steps.len());
    for raw_step in body.steps {
        let raw_channel = raw_step
            .method_column
            .as_deref()
            .or(raw_step.method_type.as_deref())
            .ok_or_else(|| {
                DomainError::BadData(
                    "Each step must name a methodColumn or methodType.".to_string(),
                )
            })?;
        let channel = canonical_page_channel(raw_channel).ok_or_else(|| {
            DomainError::BadData(format!("{raw_channel} is not a way OneUptime pages."))
        })?;
        let wait = raw_step.notify_after_minutes.unwrap_or(0);
        if wait > MAX_PAGING_LADDER_WAIT_MINUTES {
            return Err(DomainError::BadData(
                "A step's wait must be a whole number of minutes from 0 to 1440 (a day)."
                    .to_string(),
            ));
        }
        if let Some(ref level) = raw_step.push_notification_level {
            if !matches!(level.as_str(), "Critical" | "Standard") {
                return Err(DomainError::BadData(
                    "A push step must sound as a Critical alert or a Standard notification."
                        .to_string(),
                ));
            }
        }
        if let Some(repeat) = raw_step.repeat_every_minutes {
            if !VALID_REPEAT_MINUTES.contains(&repeat) {
                return Err(DomainError::BadData(
                    "A push step repeats every 1, 2, 3, 5, 10, 15 or 30 minutes, or not at all."
                        .to_string(),
                ));
            }
            if repeat > 0 && channel != "Push" {
                return Err(DomainError::BadData(
                    "Only a push step can repeat until acknowledged.".to_string(),
                ));
            }
        }
        let method_id = match raw_step.method_id.as_deref() {
            Some(mid) if !mid.trim().is_empty() => {
                Some(parse_uuid(mid, "Each step's methodId must be a valid ID.")?)
            }
            _ => None,
        };
        save_steps.push(PagingLadderSaveStep {
            start_after_minutes: wait,
            method_type: channel.to_string(),
            method_id,
            push_notification_level: if channel == "Push" {
                raw_step.push_notification_level
            } else {
                None
            },
            repeat_every_minutes: if channel == "Push" {
                raw_step.repeat_every_minutes
            } else {
                None
            },
        });
    }

    let mut keep_cards: Vec<PagingLadderKeepCard> = Vec::with_capacity(body.keep_cards.len());
    for card in body.keep_cards {
        let sev_id = parse_uuid(
            &card.severity_id,
            "Each keepCards entry needs a valid severityId.",
        )?;
        keep_cards.push(PagingLadderKeepCard {
            rule_type: card.rule_type,
            severity_id: sev_id,
        });
    }

    let save_res = state
        .oncall_store
        .apply_user_paging_ladder(&project_id, &target_uid, &save_steps, &keep_cards)
        .await?;
    tell_ladder_change(
        &state,
        &props,
        &project_id,
        &caller_id,
        &target_uid,
        &save_res,
    )
    .await;
    let plain_steps: Vec<PagingLadderStep> = save_steps
        .iter()
        .map(PagingLadderSaveStep::to_plain)
        .collect();
    Ok(json_no_cache(&json!({
        "createdCount": save_res.created_count,
        "updatedCount": save_res.updated_count,
        "deletedCount": save_res.deleted_count,
        "unchangedCount": save_res.unchanged_count,
        "applied": true,
        "userId": target_uid,
        "steps": plain_steps,
    })))
}

// ============================================================================
// 11. HolidayCalendarAPI (`read-now`)
// ============================================================================

pub(super) async fn holiday_calendar_read_now(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let project_id = assert_authenticated_project_principal(&props)?;
    assert_credential_can_write(&props)?;
    let cal_id = parse_uuid(&id, HOLIDAY_CALENDAR_NOT_FOUND)?;
    let mut cal = state
        .oncall_store
        .get_holiday_calendar(&cal_id)
        .await?
        .filter(|c| {
            c.project_id.eq_ignore_ascii_case(&project_id)
                && holds_any_permission(&props, &project_id, HOLIDAY_CALENDAR_UPDATE_PERMS)
        })
        .ok_or_else(|| DomainError::NotFound(HOLIDAY_CALENDAR_NOT_FOUND.to_string()))?;

    // `HolidayCalendarRefresher.readNow`: a calendar with a link, not read a moment ago.
    let has_host = cal
        .calendar_host
        .as_deref()
        .is_some_and(|host| !host.trim().is_empty());
    if !has_host {
        let derived = cal
            .calendar_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty())
            .and_then(|raw| {
                let normalized = raw
                    .strip_prefix("webcal://")
                    .or_else(|| raw.strip_prefix("WEBCAL://"))
                    .map(|rest| format!("https://{rest}"))
                    .unwrap_or_else(|| raw.to_string());
                url::Url::parse(&normalized)
                    .ok()
                    .and_then(|u| u.host_str().map(str::to_string))
            });
        if let Some(host) = derived {
            cal.calendar_host = Some(host);
        } else {
            return Err(DomainError::BadData(HOLIDAY_CALENDAR_NO_LINK.to_string()));
        }
    }
    let now = state.clock.now();
    if cal
        .last_read_attempt_at
        .is_some_and(|last| (now - last).num_seconds() < HOLIDAY_READ_COOLDOWN_SECS)
    {
        return Err(DomainError::BadData(HOLIDAY_READ_TOO_SOON.to_string()));
    }

    // `readCalendar`: write structured ExternalCalendarReadError + HTTP status on failure,
    // and mark attached schedules for roster refresh when linked holidays change (#14417).
    let prev_holidays = cal.holidays.clone();
    let mut holidays_changed = false;
    cal.last_read_attempt_at = Some(now);
    match state
        .notification_dispatcher
        .refresh_holiday_calendar(&cal)
        .await
    {
        Ok((holidays, _)) => {
            holidays_changed = holidays != prev_holidays;
            cal.holidays = holidays;
            cal.last_read_at = Some(now);
            cal.last_read_error = None;
            cal.last_read_http_status = None;
            cal.next_read_at = Some(now + Duration::hours(24));
        }
        Err(err) => {
            let (code, http_status) = parse_calendar_read_error(&err);
            cal.last_read_error = Some(code.as_str().to_string());
            cal.last_read_http_status = http_status;
            cal.next_read_at = Some(now + Duration::minutes(60));
        }
    }
    state
        .oncall_store
        .upsert_holiday_calendar(cal.clone())
        .await?;
    if holidays_changed {
        let _ = state
            .oncall_store
            .mark_schedules_for_holiday_calendar_refresh(&cal.id)
            .await;
    }
    Ok(json_no_cache(&json!({
        "_id": cal.id,
        "name": cal.name,
        "calendarHost": cal.calendar_host,
        "lastReadAt": cal.last_read_at,
        "lastReadAttemptAt": cal.last_read_attempt_at,
        "lastReadError": cal.last_read_error,
        "lastReadHttpStatus": cal.last_read_http_status,
        "nextReadAt": cal.next_read_at,
    })))
}

/// Helper summarizing mobile on-call endpoint contract coverage for integration checks.
pub fn mobile_oncall_contract_routes() -> HashMap<&'static str, &'static str> {
    HashMap::from([
        (
            "currentOnDutyPolicies",
            "GET /on-call-duty-policy/current-on-duty-escalation-policies",
        ),
        ("passOn", "POST /on-call-page/pass-on/:recordType/:recordId"),
        (
            "acknowledge",
            "POST /on-call-page/acknowledge/:recordType/:recordId",
        ),
        ("seen", "POST /on-call-page/seen/:recordType/:recordId"),
        (
            "overrideAddAccess",
            "POST /on-call-duty-policy-user-override/add-access",
        ),
        (
            "overrideEndNow",
            "POST /on-call-duty-policy-user-override/:id/end-now",
        ),
        ("testPagePerson", "POST /on-call-test-page/page-person"),
        (
            "testPageAcknowledge",
            "POST /on-call-test-page/acknowledge/:userOnCallLogTimelineId",
        ),
        (
            "testPageResult",
            "GET /on-call-test-page/result/:executionLogId",
        ),
    ])
}
