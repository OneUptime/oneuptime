//! `OnCallPagePassOnAPI` and `OnCallReadinessAPI`.

use super::*;

// ============================================================================
// 5. OnCallPagePassOnAPI (`pass-on`, `acknowledge`, `seen`)
// ============================================================================

#[derive(Debug, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub(super) struct PassOnRequest {
    /// Dashboard/mobile map from `executionLogId -> escalationRuleId`
    /// (`ON_CALL_PAGE_PASS_ON_ESCALATE_TO_FIELD`, `#14416`).
    #[serde(default)]
    escalate_to: HashMap<String, String>,
    /// Legacy single target escalation rule ID.
    #[serde(default)]
    target_escalation_rule_id: Option<String>,
    /// Legacy single execution log ID filter.
    #[serde(default)]
    execution_log_id: Option<String>,
}

/// The runs about a record that may still have a page of the caller's, newest first: the
/// record's runs still paging, and the runs of the caller's own pages still going out
/// (`OnCallPagePassOn.getRunIdsForRecord`).
pub(super) async fn runs_paging_caller(
    state: &IncidentsDomainState,
    project_id: &str,
    record_kind: TriggeredRecordKind,
    record_id: &str,
    user_id: &str,
) -> Result<Vec<String>, DomainError> {
    let mut run_ids: Vec<String> = state
        .oncall_store
        .list_execution_logs(project_id)
        .await?
        .into_iter()
        .filter(|run| {
            run.record_kind == record_kind
                && run.record_id.eq_ignore_ascii_case(record_id)
                && run.status.is_paging()
        })
        .map(|run| run.id)
        .collect();
    for page in state
        .oncall_store
        .list_user_on_call_logs(project_id)
        .await?
    {
        if page.user_id.eq_ignore_ascii_case(user_id)
            && page.record_kind == record_kind
            && page.record_id.eq_ignore_ascii_case(record_id)
            && page.status.is_sending()
            && !run_ids.contains(&page.execution_log_id)
        {
            run_ids.push(page.execution_log_id);
        }
    }
    Ok(run_ids)
}

/// The signed-in member asking about their pages, and the record the route names, read as
/// `OnCallPagePassOnAPI.readRecord` reads it.
pub(super) async fn page_caller(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
    record_type: &str,
    record_id: &str,
) -> Result<(String, String, TriggeredRecordKind, String), DomainError> {
    let props = resolve_auth(state, headers).await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    let kind = TriggeredRecordKind::from_route_slug(record_type)?;
    let rid = parse_uuid(record_id, "The record id is not a valid id.")?;
    Ok((project_id, user_id, kind, rid))
}

/// Same as [`page_caller`], enforcing that the server's On-Call product is switched on
/// before mutating page state.
pub(super) async fn page_write_caller(
    state: &IncidentsDomainState,
    headers: &HeaderMap,
    record_type: &str,
    record_id: &str,
) -> Result<(String, String, TriggeredRecordKind, String), DomainError> {
    let props = resolve_auth(state, headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, user_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    let kind = TriggeredRecordKind::from_route_slug(record_type)?;
    let rid = parse_uuid(record_id, "The record id is not a valid id.")?;
    Ok((project_id, user_id, kind, rid))
}

/// `GET /on-call-page/pass-on/:recordType/:recordId`: the caller's own pages about the
/// record that they can pass on, each with what passing it on would do (`OnCallOpenPagesAnswer`,
/// including `sentence`, `isObserverPage`, `isPageAgain`, `isAskedFor`, `#14416`).
pub(super) async fn get_pass_on_options(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_caller(&state, &headers, &record_type, &record_id).await?;
    let mut pages = Vec::new();
    for run_id in runs_paging_caller(&state, &project_id, kind, &rid, &user_id).await? {
        if let Some(preview) = state
            .escalation_engine
            .pass_on_preview(&run_id, &user_id)
            .await?
        {
            let run = state.oncall_store.get_execution_log(&run_id).await?;
            let sentence = pass_on_result_sentence(&preview);
            let mut page = serde_json::Map::new();
            page.insert("executionLogId".to_string(), json!(run_id));
            page.insert("preview".to_string(), json!(preview));
            page.insert("sentence".to_string(), json!(sentence));
            if let Some(ref run_rec) = run {
                if run_rec.is_observer_page {
                    page.insert("isObserverPage".to_string(), json!(true));
                }
                // A page again, whose record was acknowledged all along, and what a person
                // started, once its record is acknowledged: "Acknowledge again" answers it, as
                // the record's own Acknowledge is gone. A page of a resolved record is over, and
                // is not here.
                let is_page_again = run_rec.page_again_number > 0;
                let is_answered_as_a_page = is_page_again
                    || (run_rec.is_answered_as_a_page()
                        && state
                            .oncall_store
                            .is_triggered_record_taken(&project_id, kind, &rid, false)
                            .await?);
                if is_answered_as_a_page {
                    page.insert("isPageAgain".to_string(), json!(true));
                }
                if is_answered_as_a_page && !is_page_again {
                    page.insert("isAskedFor".to_string(), json!(true));
                }
            }
            pages.push(Value::Object(page));
        }
    }
    Ok(json_no_cache(&json!({ "pages": pages })))
}

/// `POST /on-call-page/pass-on/:recordType/:recordId`: passes on the caller's own pages about
/// the record, honoring Dashboard/mobile `{ escalateTo: { <runId>: <ruleId> } }` (`#14416`)
/// and compat `executionLogId`/`targetEscalationRuleId`.
pub(super) async fn post_pass_on(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
    body: Option<Json<PassOnRequest>>,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let req = body.map(|b| b.0).unwrap_or_default();
    let escalate_to_lower: HashMap<String, String> = req
        .escalate_to
        .iter()
        .map(|(k, v)| (k.trim().to_lowercase(), v.trim().to_string()))
        .filter(|(k, v)| !k.is_empty() && !v.is_empty())
        .collect();
    let mut run_ids = runs_paging_caller(&state, &project_id, kind, &rid, &user_id).await?;
    if let Some(raw) = req.execution_log_id.as_deref() {
        let named = parse_uuid(raw, "Invalid execution log ID.")?;
        run_ids.retain(|id| id.eq_ignore_ascii_case(&named));
    }

    let mut answers = Vec::new();
    let mut refusals = Vec::new();
    for run_id in run_ids {
        let target_rule = escalate_to_lower
            .get(&run_id.to_lowercase())
            .map(String::as_str)
            .or(req.target_escalation_rule_id.as_deref());
        let answer = state
            .escalation_engine
            .pass_on_execution(&run_id, &user_id, target_rule)
            .await?;
        if answer.passed_on {
            answers.push(answer);
        } else if answer.refusal != Some(PassOnRefusal::NotPaged) {
            refusals.push(answer);
        }
    }
    // A level picked that was not there is told beside what was passed on; with nothing
    // passed on, the most telling reason is told once.
    let (not_available, others): (Vec<_>, Vec<_>) = refusals
        .into_iter()
        .partition(|answer| answer.refusal == Some(PassOnRefusal::LevelNotAvailable));
    if answers.is_empty() {
        answers.extend(
            not_available
                .into_iter()
                .chain(others)
                .next()
                .or_else(|| Some(PassOnOutcome::refused(None, PassOnRefusal::NotPaged))),
        );
    } else {
        answers.extend(not_available);
    }
    Ok(json_no_cache(&json!({ "answers": answers })))
}

/// `POST /on-call-page/acknowledge/:recordType/:recordId`: answers the caller's own open pages
/// about the record that nobody has answered, and says how many they were
/// (`OnCallAcknowledgementTimeout.acknowledgePagesAgainForRecord`, behind "Acknowledge again").
/// Never an observer's, which is marked seen instead, and none of a record that is resolved or
/// gone: they are over.
pub(super) async fn post_acknowledge_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let open_pages: Vec<UserOnCallLogRecord> = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?
        .into_iter()
        .filter(|page| {
            page.user_id.eq_ignore_ascii_case(&user_id)
                && page.record_kind == kind
                && page.record_id.eq_ignore_ascii_case(&rid)
                && matches!(
                    page.status,
                    UserNotificationExecutionStatus::Scheduled
                        | UserNotificationExecutionStatus::Started
                        | UserNotificationExecutionStatus::Executing
                )
        })
        .collect();
    let mut acknowledged = 0_usize;
    let mut answered_runs: HashSet<String> = HashSet::new();
    let store = &state.oncall_store;
    let is_over = open_pages.is_empty()
        || store
            .is_triggered_record_taken(&project_id, kind, &rid, true)
            .await?;
    for page in open_pages.iter().filter(|_| !is_over) {
        // One answer ends every page of theirs in the run.
        if !answered_runs.contains(&page.execution_log_id) {
            let run = store.get_execution_log(&page.execution_log_id).await?;
            if !run.is_some_and(|run| !run.is_observer_page && run.acknowledged_at.is_none()) {
                continue;
            }
            state
                .escalation_engine
                .acknowledge_execution(&page.execution_log_id, &user_id)
                .await?;
            answered_runs.insert(page.execution_log_id.clone());
        }
        acknowledged += 1;
    }
    Ok(json_no_cache(&json!({ "acknowledged": acknowledged })))
}

/// `GET /on-call-page/seen/:recordType/:recordId`: open observer pages for the caller about the
/// record (`OnCallObserverOpenPagesAnswer`: `{ pages: [{ executionLogId, policyName }] }`, `#14416`),
/// plus compat `seen` / `seenAt` / `acknowledgedRecord`.
pub(super) async fn get_seen_status(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_caller(&state, &headers, &record_type, &record_id).await?;

    let logs = state
        .oncall_store
        .list_user_on_call_logs(&project_id)
        .await?;
    let mut seen_at: Option<DateTime<Utc>> = None;
    let mut open_observer_pages: Vec<Value> = Vec::new();
    let mut listed_run_ids: HashSet<String> = HashSet::new();

    for l in logs {
        if l.record_kind != kind
            || !l.record_id.eq_ignore_ascii_case(&rid)
            || !l.user_id.eq_ignore_ascii_case(&user_id)
        {
            continue;
        }
        if l.seen_at.is_some() && seen_at.is_none() {
            seen_at = l.seen_at;
        }
        if l.seen_at.is_none() && listed_run_ids.insert(l.execution_log_id.to_lowercase()) {
            if let Some(run) = state
                .oncall_store
                .get_execution_log(&l.execution_log_id)
                .await?
            {
                if run.is_observer_page && run.status.is_paging() {
                    let policy_name = if run.on_call_duty_policy_id.trim().is_empty() {
                        String::new()
                    } else {
                        state
                            .oncall_store
                            .get_policy(&run.on_call_duty_policy_id)
                            .await?
                            .map(|p| p.name)
                            .unwrap_or_default()
                    };
                    open_observer_pages.push(json!({
                        "executionLogId": run.id,
                        "policyName": policy_name,
                    }));
                }
            }
        }
    }

    Ok(json_no_cache(&json!({
        "pages": open_observer_pages,
        "recordType": kind.as_slug(),
        "recordId": rid,
        "userId": user_id,
        "seen": seen_at.is_some(),
        "seenAt": seen_at,
        "acknowledgedRecord": false,
    })))
}

/// `POST /on-call-page/seen/:recordType/:recordId`: marks the caller's open observer pages about
/// the record as seen (`OnCallObserverPageSeenAnswer`: `{ seen: N }`, `#14416`) without ever
/// acknowledging the underlying record.
pub(super) async fn post_mark_seen(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;

    let outcome = state
        .escalation_engine
        .mark_observer_seen(&project_id, kind, &rid, &user_id)
        .await?;
    Ok(json_no_cache(&outcome))
}

// ============================================================================
// 6. OnCallReadinessAPI (`OnCallReadinessService` + `OnCallSetupReminderService`)
// ============================================================================

pub(super) fn parse_readiness_refresh(q: &HashMap<String, String>) -> bool {
    q.get("refresh")
        .is_some_and(|v| v.eq_ignore_ascii_case("true") || v == "1")
}

pub(super) fn parse_whole_number_param(
    q: &HashMap<String, String>,
    name: &str,
    default: usize,
) -> Result<usize, DomainError> {
    let Some(raw) = q.get(name).filter(|s| !s.is_empty()) else {
        return Ok(default);
    };
    if !raw.chars().all(|c| c.is_ascii_digit()) {
        return Err(DomainError::BadData(format!(
            "{name} must be a whole number. Received: \"{raw}\"."
        )));
    }
    raw.parse::<usize>().map_err(|_| {
        DomainError::BadData(format!(
            "{name} must be a whole number. Received: \"{raw}\"."
        ))
    })
}

pub(super) fn parse_readiness_page_params(
    q: &HashMap<String, String>,
) -> Result<(usize, usize), DomainError> {
    let limit = parse_whole_number_param(q, "limit", READINESS_PAGE_SIZE_DEFAULT)?;
    if limit == 0 || limit > READINESS_PAGE_SIZE_MAX {
        return Err(DomainError::BadData(format!(
            "limit must be between 1 and {READINESS_PAGE_SIZE_MAX}. Received: {limit}."
        )));
    }
    let skip = parse_whole_number_param(q, "skip", 0)?;
    Ok((limit, skip))
}

/// One page of a summary: the whole scope's counts, and the people `limit` and `skip` ask for.
pub(super) fn serialize_readiness_page(
    summary: &ReadinessSummary,
    limit: usize,
    skip: usize,
) -> Value {
    let total_count = summary.people.len();
    let users: Vec<&PersonReadiness> = summary.people.iter().skip(skip).take(limit).collect();
    let mut page = json!({
        "projectId": summary.project_id,
        "readyCount": summary.count(ReadinessStatus::Ready),
        "partiallyReadyCount": summary.count(ReadinessStatus::PartiallyReady),
        "notReachableCount": summary.count(ReadinessStatus::NotReachable),
        "isFallbackEnabled": summary.is_fallback_enabled,
        // Every read behind it reaches the end of its table.
        "isTruncated": false,
        "totalCount": total_count,
        "limit": limit,
        "skip": skip,
        "hasMore": skip + users.len() < total_count,
        "users": users,
    });
    if let Some(policy_id) = &summary.on_call_duty_policy_id {
        page["onCallDutyPolicyId"] = json!(policy_id);
    }
    page
}

pub(super) fn get_cached_readiness(
    state: &IncidentsDomainState,
    cache_key: &str,
    now: DateTime<Utc>,
) -> Option<Value> {
    let guard = state.readiness_cache.read();
    guard.get(cache_key).and_then(|(cached_at, val)| {
        ((now - *cached_at).num_seconds() < READINESS_CACHE_TTL_SECS).then(|| val.clone())
    })
}

pub(super) fn put_cached_readiness(
    state: &IncidentsDomainState,
    cache_key: String,
    now: DateTime<Utc>,
    val: Value,
) {
    let mut guard = state.readiness_cache.write();
    if guard.len() > 2048 {
        guard.retain(|_, (ts, _)| (now - *ts).num_seconds() < READINESS_CACHE_TTL_SECS);
    }
    guard.insert(cache_key, (now, val));
}

pub(super) async fn readiness_policy(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(policy_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let pid = parse_uuid(&policy_id, "Invalid policy ID.")?;
    let (limit, skip) = parse_readiness_page_params(&q)?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }
    let pol = state
        .oncall_store
        .get_policy(&pid)
        .await?
        .filter(|p| p.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("On-call duty policy not found.".to_string()))?;

    let now = state.clock.now();
    let cache_key = format!(
        "{}:policy:{}:{}:{}",
        project_id.to_lowercase(),
        pol.id.to_lowercase(),
        limit,
        skip
    );
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let store = state.oncall_store.as_ref();
    let summary = readiness::summary(store, &project_id, Some(&pol.id), now).await?;
    let page = serialize_readiness_page(&summary, limit, skip);
    put_cached_readiness(&state, cache_key, now, page.clone());
    Ok(json_no_cache(&page))
}

pub(super) async fn readiness_project(
    State(state): State<Arc<IncidentsDomainState>>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let (limit, skip) = parse_readiness_page_params(&q)?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    let cache_key = format!("{}:project:{}:{}", project_id.to_lowercase(), limit, skip);
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let store = state.oncall_store.as_ref();
    let summary = readiness::summary(store, &project_id, None, now).await?;
    let page = serialize_readiness_page(&summary, limit, skip);
    put_cached_readiness(&state, cache_key, now, page.clone());
    Ok(json_no_cache(&page))
}

pub(super) async fn readiness_user(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(user_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, _) = assert_authenticated_project_member(&props)?;
    let uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let refresh = parse_readiness_refresh(&q);
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    let cache_key = format!("{}:user:{}", project_id.to_lowercase(), uid.to_lowercase());
    if !refresh {
        if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
            return Ok(json_no_cache(&cached));
        }
    }

    let store = state.oncall_store.as_ref();
    let person = readiness::of_member(store, &project_id, &uid, now)
        .await?
        .ok_or_else(|| DomainError::BadData("User is not a member of this project".to_string()))?;
    let val = json!(person);
    put_cached_readiness(&state, cache_key, now, val.clone());
    Ok(json_no_cache(&val))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SendSetupReminderRequest {
    #[serde(default)]
    user_id: Option<String>,
    #[serde(default)]
    user_ids: Option<Vec<String>>,
}

pub(super) fn setup_reminder_throttle_key(project_id: &str, user_id: &str) -> String {
    format!(
        "{SETUP_REMINDER_THROTTLE_NAMESPACE}-{}:{}",
        project_id.to_lowercase(),
        user_id.to_lowercase()
    )
}

/// Atomically claims the 24-hour setup-reminder window for `(project_id, user_id)` in Valkey
/// (falling back to the in-process throttle map). Returns `Some(token)` if claimed, `None` if
/// already reminded within the window.
pub(super) async fn claim_setup_reminder_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    now: DateTime<Utc>,
    last_sent_hint: Option<DateTime<Utc>>,
) -> Option<String> {
    let key = setup_reminder_throttle_key(project_id, user_id);
    if last_sent_hint.is_some_and(|last| (now - last).num_seconds() < SETUP_REMINDER_COOLDOWN_SECS)
    {
        return None;
    }
    let token = Uuid::new_v4().to_string();
    {
        let mut local = state.setup_reminder_throttle.write();
        if let Some((claimed_at, _)) = local.get(&key) {
            if (now - *claimed_at).num_seconds() < SETUP_REMINDER_COOLDOWN_SECS {
                return None;
            }
        }
        local.insert(key.clone(), (now, token.clone()));
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        let ttl = StdDuration::from_secs(SETUP_REMINDER_COOLDOWN_SECS as u64);
        match atomic.set_if_absent(&key, token.clone(), ttl).await {
            Ok(true) => {}
            Ok(false) => {
                return None;
            }
            Err(err) => {
                tracing::warn!(error = %err, key = %key, "setup reminder Valkey claim failed; using local throttle");
            }
        }
    }
    Some(token)
}

/// Releases a previously claimed setup-reminder window after a failed delivery so the responder
/// is not silenced for 24 hours over an SMTP error (`OnCallSetupReminderService.releaseReminderWindow`).
pub(super) async fn release_setup_reminder_window(
    state: &IncidentsDomainState,
    project_id: &str,
    user_id: &str,
    token: &str,
) {
    let key = setup_reminder_throttle_key(project_id, user_id);
    {
        let mut local = state.setup_reminder_throttle.write();
        if local.get(&key).is_some_and(|(_, t)| t == token) {
            local.remove(&key);
        }
    }
    if let Some(atomic) = state.atomic_cache_backend() {
        if let Err(err) = atomic.delete_if_value(&key, token).await {
            tracing::warn!(error = %err, key = %key, "could not release setup reminder Valkey claim");
        }
    }
}

pub(super) async fn readiness_send_setup_reminder(
    State(state): State<Arc<IncidentsDomainState>>,
    headers: HeaderMap,
    Json(body): Json<SendSetupReminderRequest>,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    assert_credentials_present(&props)?;
    state.assert_product_enabled(None, "OnCall").await?;
    let (project_id, _caller_id) = assert_authenticated_project_member(&props)?;
    assert_credential_can_write(&props)?;
    if !holds_any_permission(&props, &project_id, ACT_ON_MEMBER_PERMS) {
        return Err(DomainError::NotAuthorized(NOT_AUTHORIZED.to_string()));
    }
    let now = state.clock.now();

    // Node's batch contract: `{ userIds: [...] }` -> per-user outcomes without mutating readiness profiles.
    if let Some(raw_ids) = body.user_ids {
        let mut seen: HashSet<String> = HashSet::new();
        let mut target_ids: Vec<String> = Vec::new();
        for raw in raw_ids {
            let parsed = parse_uuid(&raw, "Invalid user ID.")?;
            if seen.insert(parsed.clone()) {
                target_ids.push(parsed);
            }
        }
        if target_ids.is_empty() {
            return Err(DomainError::BadData(
                "Select at least one responder to send a setup reminder to.".to_string(),
            ));
        }
        if target_ids.len() > SETUP_REMINDER_MAX_RECIPIENTS {
            return Err(DomainError::BadData(format!(
                "A setup reminder can be sent to at most {SETUP_REMINDER_MAX_RECIPIENTS} responders at a time. Received {}. Send the rest in a second batch.",
                target_ids.len()
            )));
        }

        let mut results = Vec::with_capacity(target_ids.len());
        let mut sent_count = 0usize;
        let mut skipped_count = 0usize;
        let mut failed_count = 0usize;

        for target_uid in target_ids {
            let Some(prof) = state
                .oncall_store
                .get_user_readiness(&project_id, &target_uid)
                .await?
            else {
                skipped_count += 1;
                results.push(json!({
                    "userId": target_uid,
                    "outcome": "SkippedNotAMember",
                    "message": "Has not joined this project yet - no reminder was sent.",
                }));
                continue;
            };
            let Some(token) = claim_setup_reminder_window(
                &state,
                &project_id,
                &target_uid,
                now,
                prof.last_setup_reminder_sent_at,
            )
            .await
            else {
                skipped_count += 1;
                results.push(json!({
                    "userId": target_uid,
                    "outcome": "SkippedAlreadyReminded",
                    "message": "A setup reminder was already sent to this user within the last 24 hours.",
                }));
                continue;
            };
            match state
                .notification_dispatcher
                .dispatch_setup_reminder(&project_id, &target_uid)
                .await
            {
                Ok(()) => {
                    sent_count += 1;
                    results.push(json!({
                        "userId": target_uid,
                        "outcome": "Sent",
                        "message": "Setup reminder sent.",
                    }));
                }
                Err(err) => {
                    release_setup_reminder_window(&state, &project_id, &target_uid, &token).await;
                    failed_count += 1;
                    results.push(json!({
                        "userId": target_uid,
                        "outcome": "Failed",
                        "message": err.to_string(),
                    }));
                }
            }
        }

        return Ok(json_no_cache(&json!({
            "results": results,
            "sentCount": sent_count,
            "skippedCount": skipped_count,
            "failedCount": failed_count,
        })));
    }

    // Single-user contract: `{ userId: "..." }` -> Valkey/in-process 24h throttle without mutating readiness profile.
    let raw_uid = body
        .user_id
        .ok_or_else(|| DomainError::BadData("userId or userIds is required.".to_string()))?;
    let target_uid = parse_uuid(&raw_uid, "Invalid user ID.")?;
    let prof = state
        .oncall_store
        .get_user_readiness(&project_id, &target_uid)
        .await?
        .ok_or_else(|| DomainError::NotFound("User readiness profile not found.".to_string()))?;

    let Some(token) = claim_setup_reminder_window(
        &state,
        &project_id,
        &target_uid,
        now,
        prof.last_setup_reminder_sent_at,
    )
    .await
    else {
        return Err(DomainError::TooManyRequests(
            "A setup reminder was already sent to this user recently.".to_string(),
        ));
    };

    if let Err(err) = state
        .notification_dispatcher
        .dispatch_setup_reminder(&project_id, &target_uid)
        .await
    {
        release_setup_reminder_window(&state, &project_id, &target_uid, &token).await;
        return Err(err);
    }

    Ok(json_no_cache(&json!({
        "sent": true,
        "userId": target_uid,
        "sentAt": now,
    })))
}
