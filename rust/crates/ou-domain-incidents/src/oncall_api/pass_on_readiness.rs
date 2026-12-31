//! `OnCallPagePassOnAPI` and `OnCallReadinessAPI`.

use super::*;
use crate::call_keypad::is_half_acknowledged;
use crate::policy_runs::execute_pending::RecordLifecycleState;
use std::iter::once;

// ============================================================================
// 5. OnCallPagePassOnAPI (`pass-on`, `acknowledge`, `seen`)
// ============================================================================

/// Why a level picked for a page cannot be read (`readEscalateTo`).
const ESCALATE_TO_UNREADABLE_MESSAGE: &str = "escalateTo must map each page's execution log id to the escalation rule id of the level to page.";

/// The levels picked to page, by the run of the page. One that is no id refuses them all:
/// whoever picked it would find another level paged.
fn read_escalate_to(body: &Value) -> Result<HashMap<String, String>, DomainError> {
    let id = |raw: &str| parse_uuid(raw, ESCALATE_TO_UNREADABLE_MESSAGE);
    match body.get("escalateTo") {
        None | Some(Value::Null) => Ok(HashMap::new()),
        Some(Value::Object(picks)) => picks
            .iter()
            .map(|(run, level)| Ok((id(run)?, id(level.as_str().unwrap_or_default())?)))
            .collect(),
        Some(_) => Err(DomainError::BadData(
            ESCALATE_TO_UNREADABLE_MESSAGE.to_string(),
        )),
    }
}

/// The runs that paged a person about a record, the latest first.
#[derive(Debug, Default)]
struct RunsOfPerson {
    /// Still paging, or the person's own page still goes out
    /// (`OnCallPagePassOn.getRunIdsForRecord`).
    open: Vec<ExecutionLogRecord>,
    /// The others.
    over: Vec<ExecutionLogRecord>,
}

async fn runs_of_person(
    state: &IncidentsDomainState,
    project_id: &str,
    record_kind: TriggeredRecordKind,
    record_id: &str,
    user_id: &str,
) -> Result<RunsOfPerson, DomainError> {
    let store = &state.oncall_store;
    let pages = store
        .list_pages_of_person_about(project_id, record_kind, record_id, user_id)
        .await?;
    let mut runs = RunsOfPerson::default();
    let mut seen: HashSet<&str> = HashSet::new();
    for page in pages.iter().rev() {
        let run_id = page.execution_log_id.as_str();
        if !seen.insert(run_id) {
            continue;
        }
        let Some(run) = store.get_execution_log(run_id).await? else {
            continue;
        };
        let goes_out = pages
            .iter()
            .any(|page| page.execution_log_id == run_id && page.status.is_sending());
        if run.status.is_paging() || goes_out {
            runs.open.push(run);
        } else {
            runs.over.push(run);
        }
    }
    Ok(runs)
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
/// including `sentence`, `isPageAgain`, `isAskedFor`, `#14416`).
pub(super) async fn get_pass_on_options(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_caller(&state, &headers, &record_type, &record_id).await?;
    let runs = runs_of_person(&state, &project_id, kind, &rid, &user_id).await?;
    let reader = state.oncall_store.reader_of(&user_id).await?;
    let words = PassOnWords::on_screen(PassOnReader::new(&reader, state.clock.now()));
    let mut pages = Vec::new();
    for run in runs.open {
        let engine = &state.escalation_engine;
        let Some(preview) = engine.pass_on_preview(&run.id, &user_id).await? else {
            continue;
        };
        let mut page = serde_json::Map::new();
        page.insert("executionLogId".to_string(), json!(run.id));
        page.insert("preview".to_string(), json!(preview));
        page.insert("sentence".to_string(), json!(words.sentence(&preview)));
        // A page again, whose record was acknowledged all along, and what a person started, once
        // its record is acknowledged: "Acknowledge again" answers it, as the record's own
        // Acknowledge is gone. A page of a resolved record is over, and is not here.
        let is_page_again = run.page_again_number > 0;
        let is_answered_as_a_page = is_page_again
            || (run.ends_only_by_answer()
                && state
                    .oncall_store
                    .read_triggered_record_state(&project_id, kind, &rid)
                    .await?
                    != RecordLifecycleState::Open);
        if is_answered_as_a_page {
            page.insert("isPageAgain".to_string(), json!(true));
        }
        if is_answered_as_a_page && !is_page_again {
            page.insert("isAskedFor".to_string(), json!(true));
        }
        pages.push(Value::Object(page));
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
    body: Option<Json<Value>>,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let body = body.map(|Json(body)| body).unwrap_or_default();
    let escalate_to = read_escalate_to(&body)?;
    let text_of = |field: &str| body.get(field).and_then(Value::as_str);
    let reader = state.oncall_store.reader_of(&user_id).await?;
    let mut runs = runs_of_person(&state, &project_id, kind, &rid, &user_id).await?;
    if let Some(raw) = text_of("executionLogId") {
        let named = parse_uuid(raw, "Invalid execution log ID.")?;
        runs.open.retain(|run| run.id.eq_ignore_ascii_case(&named));
        runs.over.retain(|run| run.id.eq_ignore_ascii_case(&named));
    }

    let engine = &state.escalation_engine;
    let mut answers = Vec::new();
    let mut refusals = Vec::new();
    for run in runs.open {
        let picked = escalate_to
            .get(&run.id.to_lowercase())
            .map(String::as_str)
            .or(text_of("targetEscalationRuleId"));
        let answer = engine.pass_on_execution(&run.id, &user_id, picked).await?;
        if answer.passed_on {
            answers.push(answer);
        } else if answer.refusal != Some(PassOnRefusal::NotPaged) {
            refusals.push(answer);
        }
    }
    // Nothing of theirs goes out any more. When a colleague took the record, that is why.
    if answers.is_empty() && refusals.is_empty() {
        for run in runs.over {
            let answer = engine.pass_on_preview_outcome(&run.id, &user_id).await?;
            if answer.refusal == Some(PassOnRefusal::RecordAcknowledged) {
                refusals.push(answer);
                break;
            }
        }
    }
    // A level picked that was not there is told beside what was passed on; with nothing
    // passed on, the most telling reason is told once: that they only observe is the last.
    refusals.sort_by_key(|answer| answer.refusal == Some(PassOnRefusal::ObserverPage));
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
    let words = PassOnWords::on_screen(PassOnReader::new(&reader, state.clock.now()));
    for answer in &mut answers {
        answer.sentence = Some(words.answer(answer, None));
    }
    Ok(json_no_cache(&json!({ "answers": answers })))
}

/// `POST /on-call-page/acknowledge/:recordType/:recordId`: answers the caller's own open pages
/// about the record that nobody has answered, and says how many they were
/// (`OnCallAcknowledgementTimeout.acknowledgePagesAgainForRecord`, behind "Acknowledge again").
/// So does it with one whose answer got no further than the page. Never an observer's, which is
/// marked seen instead, and none of a record that is resolved or gone: they are over.
pub(super) async fn post_acknowledge_page(
    State(state): State<Arc<IncidentsDomainState>>,
    Path((record_type, record_id)): Path<(String, String)>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let (project_id, user_id, kind, rid) =
        page_write_caller(&state, &headers, &record_type, &record_id).await?;
    let store = &state.oncall_store;
    let mut pages = store
        .list_pages_of_person_about(&project_id, kind, &rid, &user_id)
        .await?;
    pages.retain(|page| page.acknowledged_at.is_some() || page.status.is_open(true));
    let mut acknowledged = 0_usize;
    let mut answered_runs: HashSet<String> = HashSet::new();
    let is_over = pages.is_empty()
        || matches!(
            store
                .read_triggered_record_state(&project_id, kind, &rid)
                .await?,
            RecordLifecycleState::Resolved | RecordLifecycleState::Deleted
        );
    for page in pages.iter().filter(|_| !is_over) {
        // One answer ends every page of theirs in the run.
        if !answered_runs.contains(&page.execution_log_id) {
            let run = store.get_execution_log(&page.execution_log_id).await?;
            let Some(run) = run.filter(|run| !run.is_observer_page) else {
                continue;
            };
            let is_unanswered = match page.acknowledged_at {
                Some(answered_at) if !page.status.is_open(false) => {
                    is_half_acknowledged(&state, &run, answered_at).await?
                }
                _ => run.acknowledged_at.is_none() && page.status.is_open(run.status.is_paging()),
            };
            if !is_unanswered {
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
        .list_pages_of_person_about(&project_id, kind, &rid, &user_id)
        .await?;
    let mut seen_at: Option<DateTime<Utc>> = None;
    let mut open_observer_pages: Vec<Value> = Vec::new();
    let mut listed_run_ids: HashSet<String> = HashSet::new();

    for l in logs {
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
    let no_such_policy = || DomainError::NotFound("On-call duty policy not found.".to_string());
    let pol = state
        .oncall_store
        .get_policy(&pid)
        .await?
        .filter(|p| p.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(no_such_policy)?;
    // Whom a policy pages is told to those who may read the policy, also what is kept.
    let (reach, _) = CallerReach::of(&state, &props, &project_id, Vec::new()).await?;
    if reach.policies_read(once(&pol.id)).await?.is_empty() {
        return Err(no_such_policy());
    }
    if refresh {
        state.clear_readiness_cache(Some(&project_id));
    }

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
    if !super::schedules::ONCALL_POLICY_READ.is_held(&props, &project_id) {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to read On-Call Duty Policy.".to_string(),
        ));
    }

    let store = state.oncall_store.as_ref();
    let all_policies = store.list_policies_in_service(&project_id).await?;
    let (reach, _) = CallerReach::of(&state, &props, &project_id, Vec::new()).await?;
    let readable = reach
        .policies_read(all_policies.iter().map(|p| &p.id))
        .await?;
    let is_unscoped = readable.len() == all_policies.len();

    if refresh && is_unscoped {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    if is_unscoped {
        let cache_key = format!("{}:project:{}:{}", project_id.to_lowercase(), limit, skip);
        if !refresh {
            if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
                return Ok(json_no_cache(&cached));
            }
        }
        let summary = readiness::summary(store, &project_id, None, now).await?;
        let page = serialize_readiness_page(&summary, limit, skip);
        put_cached_readiness(&state, cache_key, now, page.clone());
        return Ok(json_no_cache(&page));
    }

    let readable_ids: Vec<String> = all_policies
        .into_iter()
        .filter(|p| readable.contains(&p.id.to_lowercase()))
        .map(|p| p.id)
        .collect();
    let summary =
        readiness::summary_for_policies(store, &project_id, &readable_ids, None, now).await?;
    let page = serialize_readiness_page(&summary, limit, skip);
    Ok(json_no_cache(&page))
}

pub(super) async fn readiness_user(
    State(state): State<Arc<IncidentsDomainState>>,
    Path(user_id): Path<String>,
    Query(q): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Result<Response, DomainError> {
    let props = resolve_auth(&state, &headers).await?;
    let (project_id, caller_id) = assert_authenticated_project_member(&props)?;
    let uid = parse_uuid(&user_id, "Invalid user ID.")?;
    let refresh = parse_readiness_refresh(&q);
    let is_self = caller_id.eq_ignore_ascii_case(&uid);
    let can_read_policies = super::schedules::ONCALL_POLICY_READ.is_held(&props, &project_id);
    if !is_self && !can_read_policies {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to read On-Call Duty Policy.".to_string(),
        ));
    }

    let store = state.oncall_store.as_ref();
    let all_policies = store.list_policies_in_service(&project_id).await?;
    let readable = if can_read_policies {
        let (reach, _) = CallerReach::of(&state, &props, &project_id, Vec::new()).await?;
        reach
            .policies_read(all_policies.iter().map(|p| &p.id))
            .await?
    } else {
        BTreeSet::new()
    };
    let is_unscoped = can_read_policies && readable.len() == all_policies.len();

    if refresh && is_unscoped {
        state.clear_readiness_cache(Some(&project_id));
    }

    let now = state.clock.now();
    if is_unscoped {
        let cache_key = format!("{}:user:{}", project_id.to_lowercase(), uid.to_lowercase());
        if !refresh {
            if let Some(cached) = get_cached_readiness(&state, &cache_key, now) {
                return Ok(json_no_cache(&cached));
            }
        }
        let person = readiness::of_member(store, &project_id, &uid, now)
            .await?
            .ok_or_else(|| {
                DomainError::BadData("User is not a member of this project".to_string())
            })?;
        let val = json!(person);
        put_cached_readiness(&state, cache_key, now, val.clone());
        return Ok(json_no_cache(&val));
    }

    let readable_ids: Vec<String> = all_policies
        .into_iter()
        .filter(|p| readable.contains(&p.id.to_lowercase()))
        .map(|p| p.id)
        .collect();
    let person = readiness::of_member_for_policies(store, &project_id, &uid, &readable_ids, now)
        .await?
        .ok_or_else(|| DomainError::BadData("User is not a member of this project".to_string()))?;
    Ok(json_no_cache(&json!(person)))
}
