//! `OnCallTestPageAPI` (including Fire Drills).

use super::*;
use crate::state::ReadinessCoverageCellRecord;

// ============================================================================
// 8. OnCallTestPageAPI (incl. Fire Drills)
// ============================================================================

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct TestPagePreviewRequest {
    #[serde(default, alias = "policyId")]
    on_call_duty_policy_id: Option<String>,
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    record_kind: Option<String>,
    #[serde(default)]
    severity_id: Option<String>,
    #[serde(default)]
    walks_escalation: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PagePersonRequest {
    /// Target user UUID; omitted by Dashboard for `"Send me a test page"` (`target.kind === "self"`).
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    record_kind: Option<String>,
    #[serde(default)]
    severity_id: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PagePolicyRequest {
    #[serde(alias = "policyId")]
    on_call_duty_policy_id: String,
    #[serde(default)]
    record_kind: Option<String>,
    #[serde(default)]
    severity_id: Option<String>,
    #[serde(default)]
    message: Option<String>,
    #[serde(default)]
    walks_escalation: bool,
}

/// Canonical `OnCallPageChannel` display label from a method type or column name.
pub(super) fn canonical_page_channel(raw: &str) -> Option<&'static str> {
    let compact: String = raw
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '_' && *c != '-')
        .collect::<String>()
        .to_ascii_lowercase();
    match compact.as_str() {
        "email" | "useremailid" => Some("Email"),
        "sms" | "usersmsid" => Some("SMS"),
        "call" | "phone" | "usercallid" => Some("Call"),
        "push" | "userpushid" => Some("Push"),
        "whatsapp" | "userwhatsappid" => Some("WhatsApp"),
        "telegram" | "usertelegramid" => Some("Telegram"),
        "slack" | "userslackid" => Some("Slack"),
        "microsoftteams" | "teams" | "usermicrosoftteamsid" => Some("Microsoft Teams"),
        "mattermost" | "usermattermostid" => Some("Mattermost"),
        "webhook" | "userwebhookid" => Some("Webhook"),
        "customchannel" | "customnotificationchannelid" => Some("Custom Channel"),
        _ => None,
    }
}

/// Whether a test page on `channel` can be acknowledged from the message itself
/// (`ON_CALL_TEST_PAGE_ACKNOWLEDGEABLE_CHANNELS`).
pub(super) fn can_acknowledge_test_page_channel(channel: &str) -> bool {
    matches!(
        channel,
        "Call" | "SMS" | "Telegram" | "Push" | "Email" | "Slack" | "Microsoft Teams" | "Mattermost"
    )
}

/// Parses `recordKind` for a test page (`"Incident"` or `"Alert"`, defaulting to `"Incident"`
/// when omitted for legacy callers).
pub(super) fn parse_test_page_record_kind(raw: Option<&str>) -> Result<&'static str, DomainError> {
    let Some(trimmed) = raw.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok("Incident");
    };
    if trimmed.eq_ignore_ascii_case("Incident") {
        Ok("Incident")
    } else if trimmed.eq_ignore_ascii_case("Alert") {
        Ok("Alert")
    } else {
        Err(DomainError::BadData(
            "recordKind must be Incident or Alert.".to_string(),
        ))
    }
}

/// Validates an optional `severityId` against the project's `IncidentSeverity` or `AlertSeverity`
/// table (`OnCallTestPageService.readSeverity`).
pub(super) async fn validate_test_page_severity(
    state: &IncidentsDomainState,
    project_id: &str,
    record_kind: &str,
    raw_severity_id: Option<&str>,
) -> Result<Option<String>, DomainError> {
    let Some(raw) = raw_severity_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let sev_id = parse_uuid(raw, "Invalid severity ID.")?;
    let found = state
        .incidents_store
        .find_project_severity(project_id, record_kind, &sev_id)
        .await?;
    if found.is_none() {
        let msg = if record_kind.eq_ignore_ascii_case("Alert") {
            "Pick one of this project's alert severities."
        } else {
            "Pick one of this project's incident severities."
        };
        return Err(DomainError::BadData(msg.to_string()));
    }
    Ok(Some(sev_id))
}

pub(super) struct TestPagePreviewPersonInput<'a> {
    pub(super) project_id: &'a str,
    pub(super) uid: &'a str,
    pub(super) include_address: bool,
    pub(super) reached_through: Option<&'a str>,
    pub(super) settings: ProjectReadinessSettings,
    pub(super) record_kind: &'a str,
    pub(super) severity_id: Option<&'a str>,
}

/// Builds one `OnCallTestPagePreviewPerson` JSON object (`OnCallTestPage.ts:986-1006`).
pub(super) async fn build_test_page_preview_person(
    state: &IncidentsDomainState,
    input: TestPagePreviewPersonInput<'_>,
) -> Result<(Value, Vec<String>), DomainError> {
    let TestPagePreviewPersonInput {
        project_id,
        uid,
        include_address,
        reached_through,
        settings,
        record_kind,
        severity_id,
    } = input;
    let profile = state
        .oncall_store
        .get_user_readiness(project_id, uid)
        .await?;
    let profiles = state
        .oncall_store
        .resolve_user_profiles(project_id, &[uid.to_string()])
        .await
        .unwrap_or_default();
    let user_name = profile
        .as_ref()
        .map(|p| p.user_name.trim())
        .filter(|n| !n.is_empty())
        .map(str::to_string)
        .or_else(|| {
            profiles
                .get(&uid.to_lowercase())
                .and_then(|p| p.name.clone().or_else(|| p.email.clone()))
        })
        .unwrap_or_else(|| uid.to_string());

    let raw_methods = profile
        .as_ref()
        .map(|p| p.methods.clone())
        .unwrap_or_default();
    let pg_rules = state
        .oncall_store
        .list_user_paging_rules_for_severity(project_id, uid, record_kind, severity_id)
        .await?;

    let target_rule_type = if record_kind.eq_ignore_ascii_case("Alert") {
        "When alert on-call policy is executed"
    } else {
        "When incident on-call policy is executed"
    };
    let (is_opted_out, has_any_rule) = if let Some(ref rules) = pg_rules {
        (rules.is_opted_out, rules.has_rule)
    } else {
        let cells: Vec<&ReadinessCoverageCellRecord> = profile
            .as_ref()
            .map(|p| {
                let narrowed: Vec<&ReadinessCoverageCellRecord> = p
                    .coverage
                    .iter()
                    .filter(|c| {
                        c.rule_type.eq_ignore_ascii_case(target_rule_type)
                            && severity_id.is_none_or(|sev| {
                                c.severity_id
                                    .as_deref()
                                    .is_some_and(|s| s.eq_ignore_ascii_case(sev))
                            })
                    })
                    .collect();
                if narrowed.is_empty() && severity_id.is_none() {
                    p.coverage.iter().collect()
                } else {
                    narrowed
                }
            })
            .unwrap_or_default();
        let opted_out = !cells.is_empty() && cells.iter().all(|c| c.is_opt_out);
        let has_rule = cells.iter().any(|c| c.has_rule);
        (opted_out, has_rule)
    };
    let has_no_rule = !is_opted_out && !has_any_rule;

    let mut preview_methods: Vec<Value> = Vec::new();
    let mut usable_channels: Vec<String> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut warning_codes: Vec<Value> = Vec::new();

    if is_opted_out {
        let msg = "They opted out of pages of this severity.".to_string();
        warnings.push(msg.clone());
        warning_codes.push(json!({ "code": "OptedOut", "message": msg }));
    } else if has_no_rule && !settings.is_fallback_enabled {
        let msg = "No on-call rule covers this severity, and project fallback is off.".to_string();
        warnings.push(msg.clone());
        warning_codes.push(json!({ "code": "NoRuleNoFallback", "message": msg }));
    } else if let Some(ref rules) = pg_rules.filter(|r| r.has_rule) {
        for m in &rules.methods {
            let channel = canonical_page_channel(&m.channel).unwrap_or(m.channel.as_str());
            if m.is_verified {
                usable_channels.push(channel.to_string());
            } else {
                let msg = format!("{channel} is not verified.");
                warnings.push(msg.clone());
                warning_codes.push(json!({
                    "code": "MethodNotVerified",
                    "channel": channel,
                    "message": msg,
                }));
            }
            let mut item = serde_json::Map::new();
            item.insert("channel".to_string(), json!(channel));
            if include_address && !m.masked_identifier.trim().is_empty() {
                item.insert("address".to_string(), json!(m.masked_identifier));
            }
            item.insert(
                "notifyAfterMinutes".to_string(),
                json!(m.notify_after_minutes),
            );
            item.insert("isVerified".to_string(), json!(m.is_verified));
            item.insert(
                "canAcknowledge".to_string(),
                json!(can_acknowledge_test_page_channel(channel)),
            );
            preview_methods.push(Value::Object(item));
        }
    } else {
        for m in &raw_methods {
            let channel = canonical_page_channel(&m.method_type).unwrap_or(m.method_type.as_str());
            let verified = m.is_verified || m.is_usable_unverified;
            if has_no_rule && !verified {
                continue;
            }
            if verified {
                usable_channels.push(channel.to_string());
            } else {
                let msg = format!("{channel} is not verified.");
                warnings.push(msg.clone());
                warning_codes.push(json!({
                    "code": "MethodNotVerified",
                    "channel": channel,
                    "message": msg,
                }));
            }
            let mut item = serde_json::Map::new();
            item.insert("channel".to_string(), json!(channel));
            if include_address && !m.masked_identifier.trim().is_empty() {
                item.insert("address".to_string(), json!(m.masked_identifier));
            }
            item.insert("notifyAfterMinutes".to_string(), json!(0));
            item.insert("isVerified".to_string(), json!(verified));
            item.insert(
                "canAcknowledge".to_string(),
                json!(can_acknowledge_test_page_channel(channel)),
            );
            if has_no_rule && verified {
                item.insert("isFallback".to_string(), json!(true));
            }
            preview_methods.push(Value::Object(item));
        }
        if has_no_rule {
            if usable_channels.is_empty() {
                let msg = "No on-call rule covers this severity, and they have no verified notification method.".to_string();
                warnings.push(msg.clone());
                warning_codes.push(json!({
                    "code": "NoRuleNothingToFallBackTo",
                    "message": msg,
                }));
            } else {
                let msg =
                    "No on-call rule covers this severity: falling back to their verified methods."
                        .to_string();
                warnings.push(msg.clone());
                warning_codes.push(json!({
                    "code": "NoRuleFallsBackToListed",
                    "message": msg,
                }));
            }
        }
    }

    let mut person = serde_json::Map::new();
    person.insert("userId".to_string(), json!(uid));
    person.insert("userName".to_string(), json!(user_name));
    if let Some(via) = reached_through {
        person.insert("reachedThrough".to_string(), json!(via));
    }
    person.insert("methods".to_string(), Value::Array(preview_methods));
    person.insert("hasNoRule".to_string(), json!(has_no_rule));
    person.insert("isOptedOut".to_string(), json!(is_opted_out));
    person.insert("warnings".to_string(), json!(warnings));
    person.insert("warningCodes".to_string(), Value::Array(warning_codes));

    Ok((Value::Object(person), usable_channels))
}

/// Computes `OnCallTestPageCost` (`OnCallTestPage.ts:1009-1029`) from the channels sent.
pub(super) fn compute_test_page_cost(channels: &[String]) -> Value {
    let mut sms_count = 0usize;
    let mut call_count = 0usize;
    let mut whatsapp_count = 0usize;
    let mut telegram_count = 0usize;
    for ch in channels {
        match ch.as_str() {
            "SMS" => sms_count += 1,
            "Call" => call_count += 1,
            "WhatsApp" => whatsapp_count += 1,
            "Telegram" => telegram_count += 1,
            _ => {}
        }
    }
    json!({
        "isPaid": false,
        "smsCount": sms_count,
        "callCount": call_count,
        "whatsAppCount": whatsapp_count,
        "telegramCount": telegram_count,
        "paidSmsCount": 0,
        "paidCallCount": 0,
        "paidWhatsAppCount": 0,
        "paidTelegramCount": 0,
    })
}

pub(super) struct PolicyTestPagePreviewInput<'a> {
    pub(super) project_id: &'a str,
    pub(super) pol: &'a OnCallPolicyRecord,
    pub(super) caller_id: &'a str,
    pub(super) overrides: &'a [UserOverrideRecord],
    pub(super) now: DateTime<Utc>,
    pub(super) record_kind: &'a str,
    pub(super) severity_id: Option<&'a str>,
}

/// Builds a full `OnCallTestPagePreview` for a policy (`OnCallTestPage.ts:1045-1068`), returning
/// `(preview_json, first_level_user_ids, compat_levels, compat_walk_levels, first_level_channels, all_walk_channels)`.
pub(super) async fn build_policy_test_page_preview(
    state: &IncidentsDomainState,
    input: PolicyTestPagePreviewInput<'_>,
) -> Result<
    (
        Value,
        Vec<String>,
        Vec<Value>,
        Vec<Value>,
        Vec<String>,
        Vec<String>,
    ),
    DomainError,
> {
    let PolicyTestPagePreviewInput {
        project_id,
        pol,
        caller_id,
        overrides,
        now,
        record_kind,
        severity_id,
    } = input;
    const ANSWER_WINDOW_MINUTES: i64 = 15;
    const MAX_TEST_WAIT_MINUTES: i64 = 2;

    let settings = state
        .oncall_store
        .get_project_readiness_settings(project_id)
        .await?;
    let rules = state.oncall_store.list_escalation_rules(&pol.id).await?;
    let empty = HashSet::new();

    let mut first_level_people: Vec<Value> = Vec::new();
    let mut first_level_user_ids: Vec<String> = Vec::new();
    let mut first_not_paged: Vec<String> = Vec::new();
    let mut first_not_paged_codes: Vec<Value> = Vec::new();
    let mut first_channels: Vec<String> = Vec::new();
    let mut all_walk_channels: Vec<String> = Vec::new();
    let mut walk_levels: Vec<Value> = Vec::new();
    let mut compat_walk_levels: Vec<Value> = Vec::new();
    let mut compat_levels: Vec<Value> = Vec::new();
    let mut walk_unreached_count: usize = 0;

    if rules.is_empty() {
        let msg = "This policy has no escalation levels.".to_string();
        first_not_paged.push(msg.clone());
        first_not_paged_codes.push(json!({
            "code": "PolicyHasNoLevels",
            "message": msg,
        }));
    } else {
        let mut starts_after: i64 = 0;
        let mut prev_wait: i64 = 0;
        let mut prev_paged_anybody = false;

        for (idx, rule) in rules.iter().enumerate() {
            let (targets, _) = state
                .escalation_engine
                .resolve_rule_targets(pol, rule, overrides, &empty, now)
                .await?;
            compat_levels.push(json!({
                "ruleId": rule.id,
                "name": rule.name,
                "order": rule.order,
                "targetUserIds": targets,
            }));

            let mut level_people: Vec<Value> = Vec::new();
            let mut level_channels: Vec<String> = Vec::new();
            let mut level_not_paged: Vec<String> = Vec::new();
            let mut level_not_paged_codes: Vec<Value> = Vec::new();

            if targets.is_empty() {
                let msg = format!(
                    "Level {} names nobody who is on call right now.",
                    rule.order
                );
                level_not_paged.push(msg.clone());
                level_not_paged_codes.push(json!({
                    "code": "LevelNamesNobody",
                    "levelOrder": rule.order,
                    "message": msg,
                }));
            } else {
                for uid in &targets {
                    let (person_val, chs) = build_test_page_preview_person(
                        state,
                        TestPagePreviewPersonInput {
                            project_id,
                            uid,
                            include_address: uid.eq_ignore_ascii_case(caller_id),
                            reached_through: None,
                            settings,
                            record_kind,
                            severity_id,
                        },
                    )
                    .await?;
                    level_people.push(person_val);
                    level_channels.extend(chs);
                }
            }

            if idx == 0 {
                first_level_user_ids = targets;
                first_level_people = level_people;
                first_not_paged = level_not_paged;
                first_not_paged_codes = level_not_paged_codes;
                first_channels.extend(level_channels.iter().cloned());
                all_walk_channels.extend(level_channels);
                prev_wait = rule.escalate_after_in_minutes;
                prev_paged_anybody = !first_level_user_ids.is_empty();
            } else {
                if prev_paged_anybody {
                    let capped_wait = prev_wait.clamp(0, MAX_TEST_WAIT_MINUTES);
                    starts_after = starts_after.saturating_add(capped_wait);
                }
                compat_walk_levels.push(json!({
                    "ruleId": rule.id,
                    "ruleName": rule.name,
                    "order": rule.order,
                    "escalateAfterInMinutes": rule.escalate_after_in_minutes,
                    "userIds": targets,
                }));
                if starts_after < ANSWER_WINDOW_MINUTES {
                    all_walk_channels.extend(level_channels);
                    walk_levels.push(json!({
                        "order": rule.order,
                        "startsAfterMinutes": starts_after,
                        "people": level_people,
                        "notPaged": level_not_paged,
                        "notPagedCodes": level_not_paged_codes,
                    }));
                } else {
                    walk_unreached_count = walk_unreached_count.saturating_add(1);
                }
                prev_wait = rule.escalate_after_in_minutes;
                prev_paged_anybody = !targets.is_empty();
            }
        }
    }

    let cost = compute_test_page_cost(&first_channels);
    let walk_cost = compute_test_page_cost(&all_walk_channels);
    let preview = json!({
        "kind": "Policy",
        "people": first_level_people,
        "notPaged": first_not_paged,
        "notPagedCodes": first_not_paged_codes,
        "levelCount": rules.len(),
        "cost": cost,
        "walkLevels": walk_levels,
        "walkUnreachedLevelCount": walk_unreached_count,
        "walkCost": walk_cost,
    });

    Ok((
        preview,
        first_level_user_ids,
        compat_levels,
        compat_walk_levels,
        first_channels,
        all_walk_channels,
    ))
}

/// Whether the caller may act on a member other than themselves - send them a test page, or
/// read what one would send them (`OnCallTestPageService.assertMaySendToMember`).
pub(super) fn assert_may_act_on_member(
    props: &InteractionProps,
    project_id: &str,
) -> Result<(), DomainError> {
    if holds_any_permission(props, project_id, ACT_ON_MEMBER_PERMS) {
        return Ok(());
    }
    Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()))
}

/// The policy a test is of, for a caller who may test it: who may edit it, asked before the
/// policy is read, and a policy of the caller's own project - one of another project and none
/// at all are answered alike (`TestSendAccess.assertMaySendTestOfSetting`).
pub(super) async fn policy_to_test(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    policy_id: &str,
    refusal: &str,
) -> Result<OnCallPolicyRecord, DomainError> {
    if !holds_any_permission(props, project_id, POLICY_EDIT_PERMS) {
        return Err(DomainError::NotAuthorized(refusal.to_string()));
    }
    state
        .oncall_store
        .get_policy(policy_id)
        .await?
        .filter(|p| p.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()))
}

pub(super) async fn test_page_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<TestPagePreviewRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let _ = body.walks_escalation;
    let record_kind = parse_test_page_record_kind(body.record_kind.as_deref())?;
    let severity_id = validate_test_page_severity(
        &state,
        &project_id,
        record_kind,
        body.severity_id.as_deref(),
    )
    .await?;
    let now = state.clock.now();

    if let Some(pid_raw) = body.on_call_duty_policy_id.as_deref() {
        let pid = parse_uuid(pid_raw, "Invalid policy ID.")?;
        let pol =
            policy_to_test(&state, &props, &project_id, &pid, TEST_POLICY_NOT_ALLOWED).await?;
        let overrides: Vec<UserOverrideRecord> = state
            .oncall_store
            .list_overrides(&project_id)
            .await?
            .into_iter()
            .map(|o| o.record)
            .collect();
        let (mut preview, _, compat_levels, _, _, _) = build_policy_test_page_preview(
            &state,
            PolicyTestPagePreviewInput {
                project_id: &project_id,
                pol: &pol,
                caller_id: &caller_id,
                overrides: &overrides,
                now,
                record_kind,
                severity_id: severity_id.as_deref(),
            },
        )
        .await?;
        if let Some(obj) = preview.as_object_mut() {
            obj.insert("mode".to_string(), json!("policy"));
            obj.insert("policyId".to_string(), json!(pol.id));
            obj.insert("levels".to_string(), Value::Array(compat_levels));
        }
        return Ok(json_no_cache(&preview));
    }

    let uid = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(raw, "Invalid user ID.")?,
        None => caller_id.clone(),
    };
    let is_self = uid.eq_ignore_ascii_case(&caller_id);
    if !is_self {
        assert_may_act_on_member(&props, &project_id)?;
    }
    let settings = state
        .oncall_store
        .get_project_readiness_settings(&project_id)
        .await?;
    let methods = state
        .oncall_store
        .get_user_readiness(&project_id, &uid)
        .await?
        .map(|p| p.methods)
        .unwrap_or_default();
    let (person, usable_channels) = build_test_page_preview_person(
        &state,
        TestPagePreviewPersonInput {
            project_id: &project_id,
            uid: &uid,
            include_address: is_self,
            reached_through: None,
            settings,
            record_kind,
            severity_id: severity_id.as_deref(),
        },
    )
    .await?;
    let cost = compute_test_page_cost(&usable_channels);
    Ok(json_no_cache(&json!({
        "kind": if is_self { "Self" } else { "Member" },
        "people": [person],
        "notPaged": [],
        "notPagedCodes": [],
        "cost": cost,
        "mode": "person",
        "userId": uid,
        "methods": methods,
    })))
}

/// A test page's run as it starts paging (`ON_CALL_RUN_PAGING_STARTED_MESSAGE`,
/// `OnCallRunStart.ts`).
pub(super) const TEST_PAGE_PAGING_STARTED: &str = "Paging started...";

/// A test page that paged its one person (`getOnCallTestPagePagingMessage(1)`,
/// `OnCallTestPage.ts`).
pub(super) const TEST_PAGE_SENT_TO_ONE: &str =
    "Test page sent to 1 person. Waiting for them to acknowledge it.";

/// A test page that reached nobody (`ON_CALL_TEST_PAGE_NOBODY_PAGED_MESSAGE`).
pub(super) const TEST_PAGE_REACHED_NOBODY: &str =
    "Test page reached nobody. Each person's line says why.";

/// The line of a person a test page could not be sent to.
pub(super) const TEST_PAGE_NOT_SENT: &str = "The page to this person could not go out.";

pub(super) async fn test_page_person(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagePersonRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let record_kind = parse_test_page_record_kind(body.record_kind.as_deref())?;
    let severity_id = validate_test_page_severity(
        &state,
        &project_id,
        record_kind,
        body.severity_id.as_deref(),
    )
    .await?;
    let target_uid = match body.user_id.as_deref() {
        Some(raw) => parse_uuid(raw, "Invalid user ID.")?,
        None => caller_id.clone(),
    };
    if target_uid != caller_id {
        assert_may_act_on_member(&props, &project_id)?;
    }

    let now = state.clock.now();
    let exec_id = Uuid::new_v4().to_string();
    let user_log_id = Uuid::new_v4().to_string();
    let line_id = Uuid::new_v4().to_string();
    let msg = body
        .message
        .unwrap_or_else(|| "OneUptime On-Call Test Page".to_string());

    // The run, paging (`OnCallDutyPolicyExecutionLogService.startTestPage`).
    let mut run = ExecutionLogRecord {
        id: exec_id.clone(),
        project_id: project_id.clone(),
        on_call_duty_policy_id: String::new(),
        record_kind: TriggeredRecordKind::TestPage,
        record_id: exec_id.clone(),
        trigger_title: msg.clone(),
        status: OnCallDutyPolicyStatus::Started,
        status_message: TEST_PAGE_PAGING_STARTED.to_string(),
        last_executed_escalation_rule_order: 1,
        last_executed_escalation_rule_id: None,
        last_escalation_rule_executed_at: Some(now),
        execute_next_escalation_rule_in_minutes: 0,
        executed_policy_repeats: 0,
        user_notification_event_count: 0,
        wait_until: None,
        acknowledged_by_user_id: None,
        acknowledged_at: None,
        created_at: now,
        passed_on_user_ids: Vec::new(),
        is_test_page: true,
        test_page_record_kind: Some(record_kind.to_string()),
        test_page_severity_id: severity_id,
        started_by_user_id: Some(caller_id.clone()),
        walks_escalation: false,
        is_observer_page: false,
        triggered_by_workflow_id: None,
        triggered_by_workflow_name: None,
    };
    state.oncall_store.upsert_execution_log(run.clone()).await?;

    // The run's line that pages the person, then their page, as Node writes them; then the
    // dispatcher, which finds the page and sends it (`startUserNotificationRuleExecution`).
    state
        .oncall_store
        .add_execution_log_timeline(ExecutionLogTimelineRecord {
            id: line_id.clone(),
            execution_log_id: exec_id.clone(),
            project_id: project_id.clone(),
            on_call_duty_policy_id: String::new(),
            escalation_rule_id: None,
            escalation_rule_order: None,
            alerted_user_id: Some(target_uid.clone()),
            team_id: None,
            schedule_id: None,
            overrided_by_user_id: None,
            status: "Executing".to_string(),
            status_message: SENDING_NOTIFICATION_TO_USER_MESSAGE.to_string(),
            is_skipped: false,
            created_at: now,
        })
        .await?;
    state
        .oncall_store
        .upsert_user_on_call_log(UserOnCallLogRecord {
            id: user_log_id.clone(),
            project_id: project_id.clone(),
            user_id: target_uid.clone(),
            execution_log_id: exec_id.clone(),
            escalation_rule_id: None,
            record_kind: TriggeredRecordKind::TestPage,
            record_id: exec_id.clone(),
            status: UserNotificationExecutionStatus::Scheduled,
            merged_into_user_on_call_log_id: None,
            status_message: Some(PAGE_SCHEDULED_MESSAGE.to_string()),
            seen_at: None,
            acknowledged_at: None,
            created_at: now,
            updated_at: now,
        })
        .await?;
    let delivered = state
        .notification_dispatcher
        .dispatch_page(&project_id, &exec_id, &target_uid, &msg)
        .await?;

    // What the run comes to: paging the person, or - the page not sent - reaching nobody,
    // with the person's line saying why.
    if delivered {
        let already_updated = state
            .oncall_store
            .list_execution_log_timelines(&exec_id)
            .await?
            .into_iter()
            .find(|row| row.id.eq_ignore_ascii_case(&line_id))
            .is_some_and(|row| row.status != "Executing");
        if !already_updated {
            state
                .oncall_store
                .set_execution_log_timeline_status(
                    &line_id,
                    "Notification Sent",
                    ON_CALL_PAGE_SENT_STATUS_MESSAGE,
                )
                .await?;
        }
        run.status = OnCallDutyPolicyStatus::Executing;
        run.status_message = TEST_PAGE_SENT_TO_ONE.to_string();
        run.user_notification_event_count = 1;
    } else {
        state
            .escalation_engine
            .end_page_not_sent(&user_log_id, &line_id, TEST_PAGE_NOT_SENT, now)
            .await?;
        run.status = OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified;
        run.status_message = TEST_PAGE_REACHED_NOBODY.to_string();
    }
    state.oncall_store.upsert_execution_log(run).await?;

    // The page's notification the dispatcher wrote, if any: what its links answer.
    let message_id = state
        .oncall_store
        .list_user_on_call_log_timelines(&project_id)
        .await?
        .into_iter()
        .find(|message| {
            message
                .user_on_call_log_id
                .eq_ignore_ascii_case(&user_log_id)
        })
        .map(|message| message.id);

    state.notify_test_page_sent(
        &project_id,
        &exec_id,
        &caller_id,
        if target_uid.eq_ignore_ascii_case(&caller_id) {
            "Self"
        } else {
            "Member"
        },
        record_kind,
    );

    Ok(json_no_cache(&json!({
        "executionLogId": exec_id,
        "pagedCount": u8::from(delivered),
        "userOnCallLogTimelineId": message_id,
        "userId": target_uid,
    })))
}

/// Records who started a test run by hand, for who may read its result.
pub(super) async fn record_sender(
    state: &IncidentsDomainState,
    mut run: ExecutionLogRecord,
    user_id: &str,
) -> Result<ExecutionLogRecord, DomainError> {
    run.started_by_user_id = Some(user_id.to_string());
    state.oncall_store.upsert_execution_log(run.clone()).await?;
    Ok(run)
}

pub(super) async fn test_page_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<PagePolicyRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let record_kind = parse_test_page_record_kind(body.record_kind.as_deref())?;
    let severity_id = validate_test_page_severity(
        &state,
        &project_id,
        record_kind,
        body.severity_id.as_deref(),
    )
    .await?;
    let pid = parse_uuid(&body.on_call_duty_policy_id, "Invalid policy ID.")?;
    let pol = policy_to_test(&state, &props, &project_id, &pid, TEST_POLICY_NOT_ALLOWED).await?;
    let (log, outcome) = state
        .escalation_engine
        .start_test_execution_with_options(
            StartExecutionRequest {
                project_id: project_id.clone(),
                on_call_duty_policy_id: pol.id,
                record_kind: TriggeredRecordKind::TestPage,
                record_id: Uuid::new_v4().to_string(),
                trigger_title: body
                    .message
                    .unwrap_or_else(|| "Policy Test Page".to_string()),
                is_test_page: true,
            },
            body.walks_escalation,
            Some(record_kind.to_string()),
            severity_id,
        )
        .await?;
    let log = record_sender(&state, log, &caller_id).await?;
    state.notify_test_page_sent(&project_id, &log.id, &caller_id, "Policy", record_kind);

    Ok(json_no_cache(&json!({
        "executionLogId": log.id,
        "status": outcome.status,
        "pagedUserIds": outcome.paged_user_ids,
    })))
}

/// Reads a monitor's failures and the on-call policies each failure pages directly from the
/// monitor's criteria (`monitorSteps`) and the project's on-call rules (`WhoIsToldService.getForMonitor`,
/// `#13876`). Policies are never taken from the request payload.
pub(super) async fn read_monitor_who_is_told(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    monitor_id: &str,
) -> Result<WhoIsToldResult, DomainError> {
    let monitor = state
        .incidents_store
        .get_monitor(monitor_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(project_id))
        .ok_or_else(|| DomainError::NotFound("Monitor not found.".to_string()))?;

    let policies = state.oncall_store.list_policies(project_id).await?;
    let policy_names: HashMap<String, String> = policies
        .into_iter()
        .map(|p| (p.id.to_lowercase(), p.name))
        .collect();
    let can_read_policies = ONCALL_POLICY_READ.is_held(props, project_id);

    let (incident_sevs, alert_sevs) = state
        .incidents_store
        .list_project_severities(project_id)
        .await?;
    let default_incident_sev_id = incident_sevs.first().map(|(id, _)| id.as_str());
    let default_alert_sev_id = alert_sevs.first().map(|(id, _)| id.as_str());
    let incident_sev_names: HashMap<String, String> = incident_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();
    let alert_sev_names: HashMap<String, String> = alert_sevs
        .iter()
        .map(|(id, name)| (id.to_lowercase(), name.clone()))
        .collect();

    let incident_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Incident)
        .await?;
    let alert_rules = state
        .oncall_store
        .list_on_call_rules(project_id, OnCallRuleKind::Alert)
        .await?;

    let ctx = MonitorWhoIsToldContext {
        policy_names: &policy_names,
        can_read_policies,
        incident_severity_names: &incident_sev_names,
        default_incident_severity_id: default_incident_sev_id,
        alert_severity_names: &alert_sev_names,
        default_alert_severity_id: default_alert_sev_id,
        incident_on_call_rules: &incident_rules,
        alert_on_call_rules: &alert_rules,
    };
    Ok(build_who_is_told_from_monitor(&monitor, &ctx))
}

/// `POST /on-call-test-page/fire-drill/preview`: derives the monitor's drillable failures and
/// their policies from the monitor's criteria and project rules via `fire_drill.rs` (`#13876`),
/// marking each policy with whether the caller may test it (`mayTest`) and resolving first-level
/// and escalation-walk targets only for policies the caller may test.
pub(super) async fn fire_drill_preview(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    // `WhoIsToldService.getForMonitor`: the monitor is read with the caller's props.
    MONITOR_READ.assert_held(&props, &project_id, "read")?;
    let body = body.map_or(Value::Null, |Json(body)| body);
    let mid = read_object_id(body.get("monitorId"), "monitorId")?;
    let requested_key = read_fire_drill_event_key(body.get("eventKey"));

    let who_is_told = read_monitor_who_is_told(&state, &props, &project_id, &mid).await?;
    let failures = fire_drill_failures(&who_is_told);
    let failure = failure_to_preview(&failures, requested_key.as_deref())?;
    let severity_id = fire_drill_severity_id(failure.event)?;

    let can_edit_policies = holds_any_permission(&props, &project_id, POLICY_EDIT_PERMS);
    let project_policies: HashMap<String, OnCallPolicyRecord> = state
        .oncall_store
        .list_policies(&project_id)
        .await?
        .into_iter()
        .map(|p| (p.id.to_lowercase(), p))
        .collect();
    let annotated = fire_drill_policies(failure.event, &mut |pid| {
        can_edit_policies && project_policies.contains_key(&pid.to_lowercase())
    });

    let now = state.clock.now();
    let overrides: Vec<UserOverrideRecord> = state
        .oncall_store
        .list_overrides(&project_id)
        .await?
        .into_iter()
        .map(|o| o.record)
        .collect();

    let mut policy_previews = Vec::with_capacity(annotated.len());
    let mut total_first_channels: Vec<String> = Vec::new();
    let mut total_walk_channels: Vec<String> = Vec::new();
    for entry in annotated {
        if !entry.may_test {
            policy_previews.push(json!({
                "policyId": entry.policy_id,
                "policyName": entry.policy_name,
                "mayTest": false,
            }));
            continue;
        }
        let Some(pol) = project_policies.get(&entry.policy_id.to_lowercase()) else {
            policy_previews.push(json!({
                "policyId": entry.policy_id,
                "policyName": entry.policy_name,
                "mayTest": false,
            }));
            continue;
        };
        let (preview, first_targets, _, compat_walk_levels, first_ch, walk_ch) =
            build_policy_test_page_preview(
                &state,
                PolicyTestPagePreviewInput {
                    project_id: &project_id,
                    pol,
                    caller_id: &caller_id,
                    overrides: &overrides,
                    now,
                    record_kind: failure.event.kind.as_str(),
                    severity_id: Some(severity_id.as_str()),
                },
            )
            .await?;
        total_first_channels.extend(first_ch);
        total_walk_channels.extend(walk_ch);
        policy_previews.push(json!({
            "policyId": entry.policy_id,
            "policyName": entry.policy_name,
            "mayTest": true,
            "preview": preview,
            "firstLevelUserIds": first_targets,
            "walkLevels": compat_walk_levels,
        }));
    }

    let events: Vec<_> = failures.iter().map(fire_drill_event).collect();
    Ok(json_no_cache(&json!({
        "monitorId": mid,
        "monitorName": who_is_told.monitor_name,
        "events": events,
        "eventKey": failure.key,
        "policies": policy_previews,
        "cost": compute_test_page_cost(&total_first_channels),
        "walkCost": compute_test_page_cost(&total_walk_channels),
    })))
}

/// `POST /on-call-test-page/fire-drill/start`: reads the monitor's failures afresh from its
/// criteria (`WhoIsToldService.getForMonitor` + `fire_drill.rs`, `#13876`), verifies the caller
/// may test EVERY policy the failure pages (all-or-nothing), and starts one test run per policy
/// honouring `walksEscalation`.
pub(super) async fn fire_drill_start(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let body = body.map_or(Value::Null, |Json(body)| body);
    let mid = read_object_id(body.get("monitorId"), "monitorId")?;
    let event_key = read_fire_drill_event_key(body.get("eventKey")).ok_or_else(|| {
        DomainError::BadData(ON_CALL_FIRE_DRILL_EVENT_KEY_MISSING_MESSAGE.to_string())
    })?;
    let walks_escalation = body
        .get("walksEscalation")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    MONITOR_READ.assert_held(&props, &project_id, "read")?;

    let who_is_told = read_monitor_who_is_told(&state, &props, &project_id, &mid).await?;
    let failures = fire_drill_failures(&who_is_told);
    let failure = failure_to_start(&failures, &event_key)?;
    let severity_id = fire_drill_severity_id(failure.event)?;

    // Every policy may be tested before any is: a drill never pages some of its policies and
    // is refused the rest.
    let mut policies = Vec::with_capacity(failure.event.policies.len());
    for pol_ref in &failure.event.policies {
        policies.push(
            policy_to_test(
                &state,
                &props,
                &project_id,
                &pol_ref.id,
                ON_CALL_FIRE_DRILL_NOT_ALLOWED_MESSAGE,
            )
            .await?,
        );
    }

    let mut exec_ids = Vec::with_capacity(policies.len());
    let mut runs = Vec::with_capacity(policies.len());
    for pol in policies {
        let (log, _) = state
            .escalation_engine
            .start_test_execution_with_options(
                StartExecutionRequest {
                    project_id: project_id.clone(),
                    on_call_duty_policy_id: pol.id.clone(),
                    record_kind: TriggeredRecordKind::TestPage,
                    record_id: mid.clone(),
                    trigger_title: format!("Fire Drill ({event_key})"),
                    is_test_page: true,
                },
                walks_escalation,
                Some(failure.event.kind.as_str().to_string()),
                Some(severity_id.clone()),
            )
            .await?;
        let log = record_sender(&state, log, &caller_id).await?;
        state.notify_test_page_sent(
            &project_id,
            &log.id,
            &caller_id,
            "Policy",
            failure.event.kind.as_str(),
        );
        runs.push(json!({
            "policyId": pol.id,
            "policyName": pol.name,
            "executionLogId": log.id,
        }));
        exec_ids.push(log.id);
    }

    let drill = FireDrillRecord {
        id: Uuid::new_v4().to_string(),
        project_id,
        monitor_id: mid,
        event_key,
        started_by_user_id: caller_id,
        started_at: state.clock.now(),
        execution_log_ids: exec_ids,
    };
    state.oncall_store.add_fire_drill(drill.clone()).await?;
    Ok(json_no_cache(&json!({
        "fireDrillId": drill.id,
        "runs": runs,
        "walksEscalation": walks_escalation,
        "id": drill.id,
        "projectId": drill.project_id,
        "monitorId": drill.monitor_id,
        "eventKey": drill.event_key,
        "startedByUserId": drill.started_by_user_id,
        "startedAt": drill.started_at,
        "executionLogIds": drill.execution_log_ids,
    })))
}

/// Maps an [`ExecutionLogRecord`] to Dashboard's `OnCallTestPageStatus` enum string
/// (`OnCallTestPage.ts:438-447`).
pub(super) fn test_page_status_of(log: &ExecutionLogRecord) -> &'static str {
    if log.acknowledged_at.is_some() {
        return "Acknowledged";
    }
    match log.status {
        OnCallDutyPolicyStatus::Scheduled
        | OnCallDutyPolicyStatus::Started
        | OnCallDutyPolicyStatus::Executing
        | OnCallDutyPolicyStatus::Waiting => "Paging",
        OnCallDutyPolicyStatus::Error => "Failed",
        OnCallDutyPolicyStatus::ExecutionCompleted
        | OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified => "Ended",
    }
}

/// Builds Dashboard's `OnCallTestPageResultSummary` for one execution log (`OnCallTestPage.ts:813`).
pub(super) async fn build_test_page_result_summary(
    state: &IncidentsDomainState,
    log: &ExecutionLogRecord,
) -> Result<Value, DomainError> {
    let policy_name = if log.on_call_duty_policy_id.trim().is_empty() {
        None
    } else {
        state
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?
            .map(|p| p.name)
    };
    let ack_name = if let Some(ref uid) = log.acknowledged_by_user_id {
        state
            .oncall_store
            .resolve_user_profiles(&log.project_id, std::slice::from_ref(uid))
            .await
            .ok()
            .and_then(|map| map.get(&uid.to_lowercase()).cloned())
            .and_then(|p| p.name.or(p.email))
    } else {
        None
    };
    let ack_after = log
        .acknowledged_at
        .map(|at| (at - log.created_at).num_seconds().max(0));
    let mut obj = serde_json::Map::new();
    obj.insert("executionLogId".to_string(), json!(log.id));
    if !log.on_call_duty_policy_id.trim().is_empty() {
        obj.insert("policyId".to_string(), json!(log.on_call_duty_policy_id));
    }
    if let Some(name) = policy_name {
        obj.insert("policyName".to_string(), json!(name));
    }
    obj.insert("status".to_string(), json!(test_page_status_of(log)));
    obj.insert("startedAt".to_string(), json!(log.created_at));
    obj.insert(
        "endsAt".to_string(),
        json!(log.created_at + Duration::minutes(15)),
    );
    if let Some(name) = ack_name {
        obj.insert("acknowledgedByName".to_string(), json!(name));
    }
    if let Some(secs) = ack_after {
        obj.insert("acknowledgedAfterSeconds".to_string(), json!(secs));
    }
    Ok(Value::Object(obj))
}

pub(super) async fn fire_drill_last(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(monitor_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let mid = parse_uuid(&monitor_id, "Invalid monitor ID.")?;
    let Some(last) = state
        .oncall_store
        .get_last_fire_drill(&project_id, &mid)
        .await?
    else {
        return Ok(json_no_cache(&json!({ "fireDrill": null })));
    };
    let starter_name = state
        .oncall_store
        .resolve_user_profiles(&project_id, std::slice::from_ref(&last.started_by_user_id))
        .await
        .ok()
        .and_then(|m| m.get(&last.started_by_user_id.to_lowercase()).cloned())
        .and_then(|p| p.name.or(p.email))
        .unwrap_or_default();
    let mut runs = Vec::with_capacity(last.execution_log_ids.len());
    let mut walks_escalation = false;
    for eid in &last.execution_log_ids {
        if let Some(log) = state.oncall_store.get_execution_log(eid).await? {
            if log.walks_escalation {
                walks_escalation = true;
            }
            runs.push(build_test_page_result_summary(&state, &log).await?);
        }
    }
    let record_kind = if last.event_key.contains(":Alert:") {
        "Alert"
    } else {
        "Incident"
    };
    Ok(json_no_cache(&json!({
        "fireDrill": {
            "fireDrillId": last.id,
            "id": last.id,
            "projectId": last.project_id,
            "monitorId": last.monitor_id,
            "eventKey": last.event_key,
            "startedByUserId": last.started_by_user_id,
            "startedByName": starter_name,
            "startedAt": last.started_at,
            "walksEscalation": walks_escalation,
            "failure": {
                "criteriaName": last.event_key,
                "recordKind": record_kind,
                "severityName": "Critical",
            },
            "runs": runs,
            "executionLogIds": last.execution_log_ids,
        }
    })))
}

/// What a message that is not the caller's own of a test page is answered with
/// (`OnCallTestPageService.ts`, `ON_CALL_TEST_PAGE_MESSAGE_NOT_FOUND_MESSAGE`): somebody
/// else's message, another project's, a real page's and none at all alike, so nobody learns
/// of a message that is not theirs.
pub(super) const TEST_PAGE_MESSAGE_NOT_FOUND: &str = "This test page was not found. It may have been sent to you in another project, or to somebody else.";

/// The signed-in person's own message of a test page, in the project the request names, and
/// its run (`OnCallTestPageService.readOwnTestPageMessage`).
pub(super) async fn read_own_test_page_message(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    raw_id: &str,
) -> Result<(UserOnCallLogTimelineRecord, ExecutionLogRecord), DomainError> {
    let id = parse_uuid(raw_id, "userOnCallLogTimelineId is required.")?;
    let not_found = || DomainError::BadData(TEST_PAGE_MESSAGE_NOT_FOUND.to_string());
    let message = state
        .oncall_store
        .get_user_on_call_log_timeline(&id)
        .await?
        .filter(|message| {
            message.project_id.eq_ignore_ascii_case(project_id)
                && message.user_id.eq_ignore_ascii_case(user_id)
        })
        .ok_or_else(not_found)?;
    let run = state
        .oncall_store
        .get_execution_log(&message.execution_log_id)
        .await?
        .filter(|run| run.is_test_page)
        .ok_or_else(not_found)?;
    Ok((message, run))
}

/// Whether the person acknowledged the test page already, from this message or another of
/// theirs (`OnCallTestPageAcknowledge.isAnswered`).
pub(super) async fn is_test_page_answered(
    state: &IncidentsDomainState,
    message: &UserOnCallLogTimelineRecord,
) -> Result<bool, DomainError> {
    Ok(state
        .oncall_store
        .list_user_on_call_log_timelines(&message.project_id)
        .await?
        .iter()
        .any(|m| {
            m.execution_log_id == message.execution_log_id
                && m.user_id == message.user_id
                && m.acknowledged_at.is_some()
        }))
}

/// `GET /on-call-test-page/acknowledge/:id`: whether the signed-in person acknowledged their
/// own test page already, as the On-Call app's test page screen asks when it opens.
pub(super) async fn test_page_acknowledge_get(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let (message, _run) =
        read_own_test_page_message(&state, &project_id, &user_id, &item_id).await?;
    let is_acknowledged = is_test_page_answered(&state, &message).await?;
    Ok(json_no_cache(&json!({ "isAcknowledged": is_acknowledged })))
}

/// `POST /on-call-test-page/acknowledge/:id`: acknowledges the signed-in person's own test
/// page, on a credential that may make changes (`TestSendAccess.getCaller`), and answers
/// `{ answer }` as `OnCallTestPageAcknowledge` does.
pub(super) async fn test_page_acknowledge_post(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(item_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let (message, run) =
        read_own_test_page_message(&state, &project_id, &user_id, &item_id).await?;
    if is_test_page_answered(&state, &message).await? {
        return Ok(json_no_cache(&json!({ "answer": "AlreadyAcknowledged" })));
    }
    state
        .escalation_engine
        .acknowledge_execution(&run.id, &user_id)
        .await?;
    state.notify_test_page_acknowledged(&project_id, &run.id, &user_id, &message.channel);
    Ok(json_no_cache(&json!({ "answer": "Acknowledged" })))
}

/// `GET /on-call-test-page/result/:executionLogId`: what became of a test page, for a
/// signed-in member (`OnCallTestPageAPI.ts`). A run that is not a test page of the caller's
/// project is no test page at all (`OnCallTestPageService.getResult`); it is read by who sent
/// it, who it paged, and who may read the project's execution logs
/// (`OnCallTestPageService.assertMayReadResult`).
pub(super) async fn test_page_result(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(execution_log_id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let eid = parse_uuid(&execution_log_id, "executionLogId is required.")?;
    let log = state
        .oncall_store
        .get_execution_log(&eid)
        .await?
        .filter(|e| e.project_id.eq_ignore_ascii_case(&project_id) && e.is_test_page)
        .ok_or_else(|| DomainError::BadData("Test page not found.".to_string()))?;
    let sent_it = log.started_by_user_id.as_deref() == Some(user_id.as_str());
    let was_paged = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?
        .iter()
        .any(|page| page.execution_log_id == log.id && page.user_id == user_id);
    if !sent_it
        && !was_paged
        && !holds_any_permission(&props, &project_id, TEST_PAGE_RESULT_READ_PERMS)
    {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let timelines = state
        .oncall_store
        .list_execution_log_timelines(&log.id)
        .await?;
    let user_timelines: Vec<UserOnCallLogTimelineRecord> = state
        .oncall_store
        .list_user_on_call_log_timelines(&project_id)
        .await?
        .into_iter()
        .filter(|m| m.execution_log_id.eq_ignore_ascii_case(&log.id))
        .collect();

    let mut profile_ids: Vec<String> = Vec::new();
    if let Some(ref uid) = log.acknowledged_by_user_id {
        profile_ids.push(uid.clone());
    }
    for line in &timelines {
        if let Some(ref uid) = line.alerted_user_id {
            profile_ids.push(uid.clone());
        }
    }
    let profiles = state
        .oncall_store
        .resolve_user_profiles(&project_id, &profile_ids)
        .await
        .unwrap_or_default();

    let policy_name = if log.on_call_duty_policy_id.trim().is_empty() {
        None
    } else {
        state
            .oncall_store
            .get_policy(&log.on_call_duty_policy_id)
            .await?
            .map(|p| p.name)
    };
    let rule_names: HashMap<String, String> = if log.on_call_duty_policy_id.trim().is_empty() {
        HashMap::new()
    } else {
        state
            .oncall_store
            .list_escalation_rules(&log.on_call_duty_policy_id)
            .await?
            .into_iter()
            .map(|r| (r.id.to_lowercase(), r.name))
            .collect()
    };

    let kind = if !log.on_call_duty_policy_id.trim().is_empty() {
        "Policy"
    } else if log.started_by_user_id.as_deref().is_some_and(|s| {
        timelines
            .first()
            .and_then(|t| t.alerted_user_id.as_deref())
            .is_some_and(|u| u.eq_ignore_ascii_case(s))
    }) {
        "Self"
    } else {
        "Member"
    };

    let mut steps: Vec<Value> = Vec::with_capacity(timelines.len());
    for line in &timelines {
        let step_status = match line.status.as_str() {
            "Successfully Acknowledged" => "Acknowledged",
            "Skipped" => "Skipped",
            "Error" => "Failed",
            _ => "Paged",
        };
        let user_name = line.alerted_user_id.as_deref().map(|uid| {
            profiles
                .get(&uid.to_lowercase())
                .and_then(|p| p.name.clone().or_else(|| p.email.clone()))
                .unwrap_or_else(|| uid.to_string())
        });
        let level_name = line
            .escalation_rule_id
            .as_deref()
            .and_then(|rid| rule_names.get(&rid.to_lowercase()))
            .cloned();
        let deliveries: Vec<Value> = user_timelines
            .iter()
            .filter(|m| {
                line.alerted_user_id
                    .as_deref()
                    .is_some_and(|uid| m.user_id.eq_ignore_ascii_case(uid))
            })
            .map(|m| {
                let d_status = if m.acknowledged_at.is_some()
                    || m.status.eq_ignore_ascii_case("Acknowledged")
                {
                    "Acknowledged"
                } else if m.status.eq_ignore_ascii_case("Error")
                    || m.status.eq_ignore_ascii_case("Skipped")
                {
                    "Failed"
                } else if m.status.eq_ignore_ascii_case("Not Answered") {
                    "Not Answered"
                } else if m.status.eq_ignore_ascii_case("Sent")
                    || m.status.eq_ignore_ascii_case("Passed On")
                {
                    "Sent"
                } else {
                    "Sending"
                };
                json!({
                    "id": m.id,
                    "channel": null,
                    "status": d_status,
                    "statusMessage": m.status_message.clone(),
                    "canAcknowledge": true,
                    "sentAt": m.created_at,
                    "acknowledgedAt": m.acknowledged_at,
                })
            })
            .collect();
        let mut step_obj = serde_json::Map::new();
        step_obj.insert("id".to_string(), json!(line.id));
        if let Some(order) = line.escalation_rule_order {
            step_obj.insert("levelOrder".to_string(), json!(order));
        }
        if let Some(name) = level_name {
            step_obj.insert("levelName".to_string(), json!(name));
        }
        if let Some(ref uid) = line.alerted_user_id {
            step_obj.insert("userId".to_string(), json!(uid));
        }
        if let Some(name) = user_name {
            step_obj.insert("userName".to_string(), json!(name));
        }
        step_obj.insert("status".to_string(), json!(step_status));
        step_obj.insert("statusMessage".to_string(), json!(line.status_message));
        step_obj.insert("deliveries".to_string(), Value::Array(deliveries));
        steps.push(Value::Object(step_obj));
    }

    let acknowledged_by_name = log.acknowledged_by_user_id.as_deref().and_then(|uid| {
        profiles
            .get(&uid.to_lowercase())
            .and_then(|p| p.name.clone().or_else(|| p.email.clone()))
    });
    let acknowledged_after_seconds = log
        .acknowledged_at
        .map(|at| (at - log.created_at).num_seconds().max(0));

    let mut result = serde_json::Map::new();
    result.insert("executionLogId".to_string(), json!(log.id));
    result.insert("kind".to_string(), json!(kind));
    if !log.on_call_duty_policy_id.trim().is_empty() {
        result.insert("policyId".to_string(), json!(log.on_call_duty_policy_id));
    }
    if let Some(name) = policy_name {
        result.insert("policyName".to_string(), json!(name));
    }
    let record_kind = log
        .test_page_record_kind
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Incident");
    let severity_name = match log.test_page_severity_id.as_deref() {
        Some(sev_id) => state
            .incidents_store
            .find_project_severity(&project_id, record_kind, sev_id)
            .await?
            .unwrap_or_else(|| "Critical".to_string()),
        None => "Critical".to_string(),
    };
    result.insert("recordKind".to_string(), json!(record_kind));
    result.insert("severityName".to_string(), json!(severity_name));
    result.insert("walksEscalation".to_string(), json!(log.walks_escalation));
    result.insert("status".to_string(), json!(test_page_status_of(&log)));
    result.insert("statusMessage".to_string(), json!(log.status_message));
    result.insert("startedAt".to_string(), json!(log.created_at));
    result.insert(
        "endsAt".to_string(),
        json!(log.created_at + Duration::minutes(15)),
    );
    if let Some(name) = acknowledged_by_name {
        result.insert("acknowledgedByName".to_string(), json!(name));
    }
    if let Some(secs) = acknowledged_after_seconds {
        result.insert("acknowledgedAfterSeconds".to_string(), json!(secs));
    }
    result.insert("steps".to_string(), Value::Array(steps));
    // Compat keys for legacy Rust callers/tests.
    result.insert("executionLog".to_string(), json!(log));
    result.insert("timelines".to_string(), json!(timelines));
    Ok(json_no_cache(&Value::Object(result)))
}
