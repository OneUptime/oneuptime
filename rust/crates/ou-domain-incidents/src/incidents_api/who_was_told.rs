//! `WhoWasToldAPI` HTTP route handlers.

use super::*;

pub(super) async fn who_was_told_incident(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(incident_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let incident_id = parse_uuid(
        &incident_id_raw,
        "Name the incident by its ID, as the incident's page address has it.",
    )?;
    // `WhoWasToldService` reads the incident with the caller's props.
    INCIDENT_READ.assert_held(&props, &project_id, "read")?;

    let inc = state
        .incidents_store
        .get_incident(&incident_id)
        .await?
        .filter(|i| i.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Incident not found.".to_string()))?;
    assert_record_readable_via_pg(
        &state,
        &props,
        &project_id,
        "Incident",
        &incident_id,
        || DomainError::NotFound("Incident not found.".to_string()),
    )
    .await?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&inc.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Incident not found.".to_string()));
    }

    who_was_told_response(&state, &props, &project_id, "incident", &incident_id).await
}

pub(super) async fn who_was_told_alert(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Path(alert_id_raw): Path<String>,
) -> Result<Response, DomainError> {
    let props = authenticate_http(
        state.auth_resolver.as_ref(),
        &headers,
        HashMap::new(),
        HashMap::new(),
        None,
    )
    .await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let alert_id = parse_uuid(
        &alert_id_raw,
        "Name the alert by its ID, as the alert's page address has it.",
    )?;
    // `WhoWasToldService` reads the alert with the caller's props.
    ALERT_READ.assert_held(&props, &project_id, "read")?;

    let alert = state
        .incidents_store
        .get_alert(&alert_id)
        .await?
        .filter(|a| a.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Alert not found.".to_string()))?;
    assert_record_readable_via_pg(&state, &props, &project_id, "Alert", &alert_id, || {
        DomainError::NotFound("Alert not found.".to_string())
    })
    .await?;
    let teams = caller_teams(&state, &props, &project_id).await;
    if !can_access_related_record(&alert.privacy, &project_id, &props, &teams) {
        return Err(DomainError::NotFound("Alert not found.".to_string()));
    }

    who_was_told_response(&state, &props, &project_id, "alert", &alert_id).await
}

pub(super) const EMAIL_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::EMAIL_LOG, DatabaseRequestType::Read);
pub(super) const SMS_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::SMS_LOG, DatabaseRequestType::Read);
pub(super) const CALL_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::CALL_LOG, DatabaseRequestType::Read);
pub(super) const PUSH_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::PUSH_NOTIFICATION_LOG,
    DatabaseRequestType::Read,
);
pub(super) const WHATSAPP_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::WHATS_APP_LOG,
    DatabaseRequestType::Read,
);
pub(super) const TELEGRAM_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::TELEGRAM_LOG,
    DatabaseRequestType::Read,
);
pub(super) const WEBHOOK_LOG_READ: TableAccess =
    TableAccess::from_ir(ir_table_permissions::WEBHOOK_LOG, DatabaseRequestType::Read);
pub(super) const WORKSPACE_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::WORKSPACE_NOTIFICATION_LOG,
    DatabaseRequestType::Read,
);
pub(super) const ONCALL_EXECUTION_LOG_READ: TableAccess = TableAccess::from_ir(
    ir_table_permissions::ON_CALL_DUTY_POLICY_EXECUTION_LOG,
    DatabaseRequestType::Read,
);

/// Maps a notification entry's channel to `(WhoWasToldLogKind, OnCallPageChannel, Option<WorkspaceType>, TableAccess)`.
pub(super) fn who_was_told_log_meta(
    entry: &WhoWasToldEntry,
) -> (
    &'static str,
    &'static str,
    Option<&'static str>,
    &'static TableAccess,
) {
    let ch = entry.channel.trim();
    match ch.to_ascii_lowercase().as_str() {
        "email" => ("Email", "Email", None, &EMAIL_LOG_READ),
        "sms" => ("SMS", "SMS", None, &SMS_LOG_READ),
        "call" => ("Call", "Call", None, &CALL_LOG_READ),
        "push" => ("Push", "Push", None, &PUSH_LOG_READ),
        "whatsapp" => ("WhatsApp", "WhatsApp", None, &WHATSAPP_LOG_READ),
        "telegram" => ("Telegram", "Telegram", None, &TELEGRAM_LOG_READ),
        "webhook" => ("Webhook", "Webhook", None, &WEBHOOK_LOG_READ),
        "slack" => ("Workspace", "Slack", Some("Slack"), &WORKSPACE_LOG_READ),
        "microsoftteams" | "microsoft teams" => (
            "Workspace",
            "MicrosoftTeams",
            Some("MicrosoftTeams"),
            &WORKSPACE_LOG_READ,
        ),
        "mattermost" => (
            "Workspace",
            "Mattermost",
            Some("Mattermost"),
            &WORKSPACE_LOG_READ,
        ),
        "matrix" => ("Workspace", "Matrix", Some("Matrix"), &WORKSPACE_LOG_READ),
        _ => ("Workspace", "Slack", Some("Slack"), &WORKSPACE_LOG_READ),
    }
}

/// Maps a notification log's raw status string to `OnCallTestPageDeliveryStatus`
/// (`Delivered`, `Sent`, `Sending`, `Failed`, `NotAnswered`).
pub(super) fn who_was_told_delivery_status(kind: &str, raw_status: &str) -> &'static str {
    let lower = raw_status.trim().to_ascii_lowercase();
    match lower.as_str() {
        "delivered" => "Delivered",
        "success" | "sent" | "acknowledged" => "Sent",
        "error" | "failed" | "undelivered" => "Failed",
        "no-answer" | "no answer" | "busy" | "canceled" | "cancelled" | "notanswered"
            if kind == "Call" =>
        {
            "NotAnswered"
        }
        "queued" | "sending" | "calling" | "ringing" | "scheduled" | "pending" | "initiated" => {
            "Sending"
        }
        _ => "Sent",
    }
}

pub(super) fn is_delivery_out(delivery_status: &str) -> bool {
    matches!(delivery_status, "Delivered" | "Sent" | "NotAnswered")
}

pub(super) fn who_was_told_step_status(raw_status: &str) -> &'static str {
    match raw_status {
        "Successfully Acknowledged" | "Acknowledged" => "Acknowledged",
        "Skipped" => "Skipped",
        "Error" | "Failed" => "Failed",
        _ => "Paged",
    }
}

pub(super) fn execution_log_status_str(status: OnCallDutyPolicyStatus) -> &'static str {
    match status {
        OnCallDutyPolicyStatus::Waiting => "Waiting",
        OnCallDutyPolicyStatus::Scheduled => "Scheduled",
        OnCallDutyPolicyStatus::Started => "Started",
        OnCallDutyPolicyStatus::Executing => "Executing",
        OnCallDutyPolicyStatus::ExecutionCompleted => "Executed",
        OnCallDutyPolicyStatus::ExecutionCompletedNoOneNotified => "Executed",
        OnCallDutyPolicyStatus::Error => "Error",
    }
}

pub(super) fn aggregate_person_status(
    pages: &[Value],
    notifications: &[Value],
    pages_under_way: usize,
) -> &'static str {
    if pages
        .iter()
        .any(|p| p.get("status").and_then(Value::as_str) == Some("Acknowledged"))
    {
        return "Acknowledged";
    }
    let any_out = notifications.iter().any(|n| {
        n.get("status")
            .and_then(Value::as_str)
            .is_some_and(is_delivery_out)
    }) || pages.iter().any(|p| {
        p.get("status").and_then(Value::as_str) == Some("Paged")
            && p.get("channels")
                .and_then(Value::as_array)
                .is_some_and(|c| !c.is_empty())
    });
    if any_out {
        return "Told";
    }
    let any_sending = pages_under_way > 0
        || notifications
            .iter()
            .any(|n| n.get("status").and_then(Value::as_str) == Some("Sending"));
    if any_sending {
        return "Sending";
    }
    let any_failed = notifications
        .iter()
        .any(|n| n.get("status").and_then(Value::as_str) == Some("Failed"))
        || pages
            .iter()
            .any(|p| p.get("status").and_then(Value::as_str) == Some("Failed"));
    if any_failed {
        return "Failed";
    }
    if !pages.is_empty()
        && pages
            .iter()
            .all(|p| p.get("status").and_then(Value::as_str) == Some("Skipped"))
    {
        return "Skipped";
    }
    if !pages.is_empty() {
        "Told"
    } else {
        "Sending"
    }
}

pub(super) fn map_notification_method_to_channel(method: &str) -> Option<&'static str> {
    match method.trim().to_ascii_lowercase().as_str() {
        "email" => Some("Email"),
        "sms" => Some("SMS"),
        "call" => Some("Call"),
        "push" | "pushnotification" => Some("Push"),
        "whatsapp" => Some("WhatsApp"),
        "telegram" => Some("Telegram"),
        "slack" => Some("Slack"),
        "microsoftteams" | "microsoft teams" => Some("MicrosoftTeams"),
        "mattermost" => Some("Mattermost"),
        "matrix" => Some("Matrix"),
        _ => None,
    }
}

struct WhoWasToldPersonDraft {
    user_id: String,
    name: String,
    pages: Vec<(DateTime<Utc>, Value)>,
    notifications: Vec<(DateTime<Utc>, Value)>,
    acknowledged_times: Vec<DateTime<Utc>>,
    pages_under_way: usize,
    failed_count: usize,
}

struct WhoWasToldChannelDraft {
    key: String,
    channel: String,
    name: String,
    workspace_type: Option<String>,
    notifications: Vec<(DateTime<Utc>, Value)>,
    failed_count: usize,
}

async fn collect_who_was_told_runs(
    state: &IncidentsDomainState,
    project_id: &str,
    mut matching_runs: Vec<crate::escalation::ExecutionLogRecord>,
    people_map: &mut HashMap<String, WhoWasToldPersonDraft>,
) -> Result<(Vec<Value>, Vec<Value>), DomainError> {
    let mut runs_out: Vec<Value> = Vec::new();
    let mut not_paged_out: Vec<Value> = Vec::new();
    if matching_runs.is_empty() {
        return Ok((runs_out, not_paged_out));
    }

    let user_logs = state
        .oncall_store
        .list_user_on_call_logs(project_id)
        .await?;
    let user_timelines = state
        .oncall_store
        .list_user_on_call_log_timelines(project_id)
        .await?;

    let mut policy_names: HashMap<String, String> = HashMap::new();
    let mut rule_info: HashMap<String, (i32, String)> = HashMap::new();
    for run in &matching_runs {
        let pid = run.on_call_duty_policy_id.to_lowercase();
        if !pid.is_empty() && !policy_names.contains_key(&pid) {
            if let Some(pol) = state.oncall_store.get_policy(&pid).await? {
                policy_names.insert(pid.clone(), pol.name);
            }
            for rule in state.oncall_store.list_escalation_rules(&pid).await? {
                rule_info.insert(rule.id.to_lowercase(), (rule.order, rule.name));
            }
        }
    }

    matching_runs.sort_by(|a, b| a.created_at.cmp(&b.created_at).then(a.id.cmp(&b.id)));

    for run in matching_runs {
        let pid = run.on_call_duty_policy_id.to_lowercase();
        let is_direct_page = pid.is_empty();
        let policy_name = policy_names.get(&pid).cloned().unwrap_or_default();

        let mut run_obj = Map::new();
        run_obj.insert("id".to_string(), json!(run.id));
        if !is_direct_page {
            run_obj.insert("policyId".to_string(), json!(run.on_call_duty_policy_id));
        }
        run_obj.insert("policyName".to_string(), json!(policy_name));
        run_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
        run_obj.insert(
            "status".to_string(),
            json!(execution_log_status_str(run.status)),
        );
        run_obj.insert("statusMessage".to_string(), json!(run.status_message));
        run_obj.insert("startedAt".to_string(), json!(run.created_at.to_rfc3339()));
        if let Some(ack_at) = run.acknowledged_at {
            run_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
        }
        runs_out.push(Value::Object(run_obj));

        let steps = state
            .oncall_store
            .list_execution_log_timelines(&run.id)
            .await?;
        let mut seen_run_users: HashSet<String> = HashSet::new();

        for step in steps {
            let rule_meta = step
                .escalation_rule_id
                .as_deref()
                .and_then(|id| rule_info.get(&id.to_lowercase()));
            if let Some(ref uid) = step.alerted_user_id {
                let uid_key = uid.to_lowercase();
                seen_run_users.insert(uid_key.clone());

                let matching_user_log = user_logs.iter().find(|ul| {
                    ul.execution_log_id.eq_ignore_ascii_case(&run.id)
                        && ul.user_id.eq_ignore_ascii_case(uid)
                });
                let mut channels: Vec<String> = Vec::new();
                let mut user_ack_at = matching_user_log.and_then(|ul| ul.acknowledged_at);
                for ut in user_timelines.iter().filter(|ut| {
                    ut.execution_log_id.eq_ignore_ascii_case(&run.id)
                        && ut.user_id.eq_ignore_ascii_case(uid)
                }) {
                    if let Some(ch) = map_notification_method_to_channel(&ut.channel) {
                        if !channels.iter().any(|c| c == ch) {
                            channels.push(ch.to_string());
                        }
                    }
                    if user_ack_at.is_none() {
                        user_ack_at = ut.acknowledged_at;
                    }
                }
                let is_ack = user_ack_at.is_some()
                    || step.status == "Successfully Acknowledged"
                    || step.status == "Acknowledged";
                let page_status = if is_ack {
                    "Acknowledged"
                } else {
                    who_was_told_step_status(&step.status)
                };
                let under_way = matches!(step.status.as_str(), "Started" | "Executing");

                let mut page_obj = Map::new();
                page_obj.insert("id".to_string(), json!(step.id));
                page_obj.insert("runId".to_string(), json!(run.id));
                page_obj.insert("policyName".to_string(), json!(policy_name));
                page_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
                if let Some((order, name)) = rule_meta {
                    page_obj.insert("levelOrder".to_string(), json!(order));
                    if !name.is_empty() {
                        page_obj.insert("levelName".to_string(), json!(name));
                    }
                }
                page_obj.insert("status".to_string(), json!(page_status));
                page_obj.insert("statusMessage".to_string(), json!(step.status_message));
                page_obj.insert("channels".to_string(), json!(channels));
                page_obj.insert("pagedAt".to_string(), json!(step.created_at.to_rfc3339()));
                if let Some(ack_at) = user_ack_at {
                    page_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
                }

                let draft = people_map
                    .entry(uid_key)
                    .or_insert_with(|| WhoWasToldPersonDraft {
                        user_id: uid.to_lowercase(),
                        name: String::new(),
                        pages: Vec::new(),
                        notifications: Vec::new(),
                        acknowledged_times: Vec::new(),
                        pages_under_way: 0,
                        failed_count: 0,
                    });
                if under_way {
                    draft.pages_under_way += 1;
                }
                if let Some(ack_at) = user_ack_at {
                    draft.acknowledged_times.push(ack_at);
                }
                draft.pages.push((step.created_at, Value::Object(page_obj)));
            } else {
                let mut target_obj = Map::new();
                target_obj.insert("id".to_string(), json!(step.id));
                target_obj.insert("runId".to_string(), json!(run.id));
                target_obj.insert("policyName".to_string(), json!(policy_name));
                target_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
                if let Some((order, name)) = rule_meta {
                    target_obj.insert("levelOrder".to_string(), json!(order));
                    if !name.is_empty() {
                        target_obj.insert("levelName".to_string(), json!(name));
                    }
                }
                target_obj.insert("statusMessage".to_string(), json!(step.status_message));
                target_obj.insert("at".to_string(), json!(step.created_at.to_rfc3339()));
                not_paged_out.push(Value::Object(target_obj));
            }
        }

        // Include any UserOnCallLog rows for this run whose user had no ExecutionLogTimeline row.
        for ul in user_logs
            .iter()
            .filter(|ul| ul.execution_log_id.eq_ignore_ascii_case(&run.id))
        {
            let uid_key = ul.user_id.to_lowercase();
            if !seen_run_users.insert(uid_key.clone()) {
                continue;
            }
            let mut channels: Vec<String> = Vec::new();
            for ut in user_timelines.iter().filter(|ut| {
                ut.execution_log_id.eq_ignore_ascii_case(&run.id)
                    && ut.user_id.eq_ignore_ascii_case(&ul.user_id)
            }) {
                if let Some(ch) = map_notification_method_to_channel(&ut.channel) {
                    if !channels.iter().any(|c| c == ch) {
                        channels.push(ch.to_string());
                    }
                }
            }
            let page_status = if ul.acknowledged_at.is_some() {
                "Acknowledged"
            } else {
                "Paged"
            };
            let mut page_obj = Map::new();
            page_obj.insert("id".to_string(), json!(ul.id));
            page_obj.insert("runId".to_string(), json!(run.id));
            page_obj.insert("policyName".to_string(), json!(policy_name));
            page_obj.insert("isDirectPage".to_string(), json!(is_direct_page));
            page_obj.insert("status".to_string(), json!(page_status));
            page_obj.insert("statusMessage".to_string(), json!(ul.status_message));
            page_obj.insert("channels".to_string(), json!(channels));
            page_obj.insert("pagedAt".to_string(), json!(ul.created_at.to_rfc3339()));
            if let Some(ack_at) = ul.acknowledged_at {
                page_obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
            }
            let draft = people_map
                .entry(uid_key)
                .or_insert_with(|| WhoWasToldPersonDraft {
                    user_id: ul.user_id.to_lowercase(),
                    name: String::new(),
                    pages: Vec::new(),
                    notifications: Vec::new(),
                    acknowledged_times: Vec::new(),
                    pages_under_way: 0,
                    failed_count: 0,
                });
            if let Some(ack_at) = ul.acknowledged_at {
                draft.acknowledged_times.push(ack_at);
            }
            draft.pages.push((ul.created_at, Value::Object(page_obj)));
        }
    }

    Ok((runs_out, not_paged_out))
}

fn group_who_was_told_logs(
    visible_logs: Vec<WhoWasToldEntry>,
    people_map: &mut HashMap<String, WhoWasToldPersonDraft>,
    channels_map: &mut HashMap<String, WhoWasToldChannelDraft>,
) {
    for entry in visible_logs {
        let (kind, channel, ws_type, _) = who_was_told_log_meta(&entry);
        let delivery_status = who_was_told_delivery_status(kind, &entry.status);
        let is_failed = delivery_status == "Failed";
        let workspace_type = entry
            .workspace_type
            .clone()
            .or_else(|| ws_type.map(str::to_string));

        let mut notif = Map::new();
        notif.insert("id".to_string(), json!(entry.id));
        notif.insert("kind".to_string(), json!(kind));
        notif.insert("channel".to_string(), json!(channel));
        notif.insert("status".to_string(), json!(delivery_status));
        notif.insert(
            "logStatus".to_string(),
            json!({ "kind": kind, "status": entry.status }),
        );
        notif.insert("sentAt".to_string(), json!(entry.sent_at.to_rfc3339()));
        notif.insert("isOnCallPage".to_string(), json!(entry.is_on_call_page));
        if matches!(delivery_status, "Failed" | "NotAnswered") {
            if let Some(ref msg) = entry.status_message {
                if !msg.trim().is_empty() {
                    notif.insert("statusMessage".to_string(), json!(msg));
                }
            }
            if let Some(ref code) = entry.error_code {
                if !code.trim().is_empty() {
                    notif.insert("errorCode".to_string(), json!(code.trim()));
                }
            }
        }
        if let Some(ref ws) = workspace_type {
            notif.insert("workspaceType".to_string(), json!(ws));
        }

        if let Some(uid) = entry.user_id.as_deref().filter(|s| !s.trim().is_empty()) {
            let uid_key = uid.to_lowercase();
            let display_name = entry
                .user_name
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .unwrap_or(entry.recipient_label.trim());
            let draft = people_map
                .entry(uid_key)
                .or_insert_with(|| WhoWasToldPersonDraft {
                    user_id: uid.to_lowercase(),
                    name: display_name.to_string(),
                    pages: Vec::new(),
                    notifications: Vec::new(),
                    acknowledged_times: Vec::new(),
                    pages_under_way: 0,
                    failed_count: 0,
                });
            if draft.name.is_empty() && !display_name.is_empty() {
                draft.name = display_name.to_string();
            }
            if is_failed {
                draft.failed_count += 1;
            }
            draft
                .notifications
                .push((entry.sent_at, Value::Object(notif)));
        } else {
            let target_name = if kind == "Workspace" {
                entry
                    .channel_name
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .or_else(|| entry.channel_id.as_deref().filter(|s| !s.trim().is_empty()))
                    .unwrap_or(entry.recipient_label.trim())
            } else {
                entry
                    .address
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(entry.recipient_label.trim())
            };
            let key_part = if kind == "Workspace" {
                entry
                    .channel_id
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or(target_name)
            } else {
                target_name
            };
            let key = format!("{channel}|{}", key_part.to_lowercase());
            let draft = channels_map
                .entry(key.clone())
                .or_insert_with(|| WhoWasToldChannelDraft {
                    key,
                    channel: channel.to_string(),
                    name: target_name.to_string(),
                    workspace_type: workspace_type.clone(),
                    notifications: Vec::new(),
                    failed_count: 0,
                });
            if draft.name.is_empty() && !target_name.is_empty() {
                draft.name = target_name.to_string();
            }
            if is_failed {
                draft.failed_count += 1;
            }
            draft
                .notifications
                .push((entry.sent_at, Value::Object(notif)));
        }
    }
}

fn finalize_who_was_told_people_and_channels(
    people_map: HashMap<String, WhoWasToldPersonDraft>,
    channels_map: HashMap<String, WhoWasToldChannelDraft>,
) -> (Vec<Value>, Vec<Value>) {
    let mut people_with_sort: Vec<(Option<DateTime<Utc>>, String, Value)> = Vec::new();
    for (_, mut draft) in people_map {
        draft.pages.sort_by_key(|(at, _)| *at);
        draft.notifications.sort_by_key(|(at, _)| *at);
        let first_at = draft
            .pages
            .iter()
            .map(|(at, _)| *at)
            .chain(draft.notifications.iter().map(|(at, _)| *at))
            .min();
        let last_at = draft
            .pages
            .iter()
            .map(|(at, _)| *at)
            .chain(draft.notifications.iter().map(|(at, _)| *at))
            .max();
        let pages_vals: Vec<Value> = draft.pages.into_iter().map(|(_, v)| v).collect();
        let notifs_vals: Vec<Value> = draft.notifications.into_iter().map(|(_, v)| v).collect();
        let status = aggregate_person_status(&pages_vals, &notifs_vals, draft.pages_under_way);
        let mut obj = Map::new();
        obj.insert("userId".to_string(), json!(draft.user_id));
        obj.insert("name".to_string(), json!(draft.name));
        obj.insert("status".to_string(), json!(status));
        obj.insert(
            "firstAt".to_string(),
            json!(first_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert(
            "lastAt".to_string(),
            json!(last_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        if let Some(ack_at) = draft.acknowledged_times.into_iter().min() {
            obj.insert("acknowledgedAt".to_string(), json!(ack_at.to_rfc3339()));
        }
        obj.insert("pages".to_string(), Value::Array(pages_vals));
        obj.insert("notifications".to_string(), Value::Array(notifs_vals));
        obj.insert("failedCount".to_string(), json!(draft.failed_count));
        let tie_key = format!("{}\u{0}{}", draft.name, draft.user_id);
        people_with_sort.push((first_at, tie_key, Value::Object(obj)));
    }
    people_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let people_out: Vec<Value> = people_with_sort.into_iter().map(|(_, _, v)| v).collect();

    let mut channels_with_sort: Vec<(Option<DateTime<Utc>>, String, Value)> = Vec::new();
    for (_, mut draft) in channels_map {
        draft.notifications.sort_by_key(|(at, _)| *at);
        let first_at = draft.notifications.iter().map(|(at, _)| *at).min();
        let last_at = draft.notifications.iter().map(|(at, _)| *at).max();
        let notifs_vals: Vec<Value> = draft.notifications.into_iter().map(|(_, v)| v).collect();
        let status = aggregate_person_status(&[], &notifs_vals, 0);
        let mut obj = Map::new();
        obj.insert("key".to_string(), json!(draft.key));
        obj.insert("channel".to_string(), json!(draft.channel));
        obj.insert("name".to_string(), json!(draft.name));
        if let Some(ws) = draft.workspace_type {
            obj.insert("workspaceType".to_string(), json!(ws));
        }
        obj.insert("status".to_string(), json!(status));
        obj.insert(
            "firstAt".to_string(),
            json!(first_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert(
            "lastAt".to_string(),
            json!(last_at.map(|t| t.to_rfc3339()).unwrap_or_default()),
        );
        obj.insert("notifications".to_string(), Value::Array(notifs_vals));
        obj.insert("failedCount".to_string(), json!(draft.failed_count));
        channels_with_sort.push((first_at, draft.key, Value::Object(obj)));
    }
    channels_with_sort.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let channels_out: Vec<Value> = channels_with_sort.into_iter().map(|(_, _, v)| v).collect();

    (people_out, channels_out)
}

/// Builds Node's full `WhoWasToldResult` (`packages/Common/Types/Notification/WhoWasTold.ts` &
/// `WhoWasToldApi.ts`, #14082) combining all 8 notification log tables with
/// `OnCallDutyPolicyExecutionLog` / `ExecutionLogTimeline` / `UserOnCallLog` /
/// `UserOnCallLogTimeline`.
pub(super) async fn who_was_told_response(
    state: &IncidentsDomainState,
    props: &InteractionProps,
    project_id: &str,
    record_kind: &str,
    record_id: &str,
) -> Result<Response, DomainError> {
    let is_incident = record_kind.eq_ignore_ascii_case("incident");
    let wire_record_kind = if is_incident { "Incident" } else { "Alert" };
    let target_exec_kind = if is_incident {
        TriggeredRecordKind::Incident
    } else {
        TriggeredRecordKind::Alert
    };

    let entries = state
        .incidents_store
        .list_who_was_told(project_id, record_kind, record_id)
        .await?;
    let can_read_restricted =
        holds_any_permission(props, project_id, &["ProjectOwner", "ProjectAdmin"]);

    let mut hidden_notification_count = 0usize;
    let mut visible_logs: Vec<WhoWasToldEntry> = Vec::new();
    for entry in entries {
        let (_, _, _, table_access) = who_was_told_log_meta(&entry);
        let table_readable = table_access.is_held(props, project_id);
        let restricted_blocked = entry.restricted && !can_read_restricted;
        if !table_readable || restricted_blocked {
            hidden_notification_count += 1;
        } else {
            visible_logs.push(entry);
        }
    }

    let all_runs = state.oncall_store.list_execution_logs(project_id).await?;
    let matching_runs: Vec<_> = all_runs
        .into_iter()
        .filter(|r| {
            r.record_kind == target_exec_kind && r.record_id.eq_ignore_ascii_case(record_id)
        })
        .collect();

    let can_read_runs = ONCALL_EXECUTION_LOG_READ.is_held(props, project_id);
    let mut people_map: HashMap<String, WhoWasToldPersonDraft> = HashMap::new();
    let mut channels_map: HashMap<String, WhoWasToldChannelDraft> = HashMap::new();

    let (hidden_run_count, runs_out, not_paged_out) = if !can_read_runs {
        (matching_runs.len(), Vec::new(), Vec::new())
    } else {
        let (runs, not_paged) =
            collect_who_was_told_runs(state, project_id, matching_runs, &mut people_map).await?;
        (0, runs, not_paged)
    };

    group_who_was_told_logs(visible_logs, &mut people_map, &mut channels_map);
    let (people_out, channels_out) =
        finalize_who_was_told_people_and_channels(people_map, channels_map);

    Ok(json_no_cache(&json!({
        "recordKind": wire_record_kind,
        "recordId": record_id,
        "checkedAt": state.clock.now().to_rfc3339(),
        "people": people_out,
        "channels": channels_out,
        "notPaged": not_paged_out,
        "runs": runs_out,
        "hiddenNotificationCount": hidden_notification_count,
        "hiddenRunCount": hidden_run_count,
        "isTruncated": false,
    })))
}

#[cfg(test)]
#[path = "who_was_told_tests.rs"]
mod tests;
