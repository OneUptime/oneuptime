//! TeamMemberAPI handlers.

use super::*;

// ============================================================================
// TeamMemberAPI Handlers
// ============================================================================

pub(super) const TEAM_MEMBER_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectTeam",
];

pub(super) const TEAM_MEMBER_CREATE_PERMISSIONS: &[&str] =
    &["ProjectOwner", "ProjectAdmin", "InviteProjectTeamMembers"];

pub(super) const EMAIL_LOG_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadEmailLog",
];

const EMAIL_LOG_RECORD_COLUMNS: &[&str] = &[
    "incidentId",
    "alertId",
    "monitorId",
    "scheduledMaintenanceId",
    "statusPageId",
    "statusPageAnnouncementId",
    "onCallDutyPolicyId",
    "onCallDutyPolicyEscalationRuleId",
    "onCallDutyPolicyScheduleId",
    "teamId",
    "userOnCallLogTimelineId",
];

const CANNOT_SEE_MEMBERS_MESSAGE: &str =
    "You do not have permission to see this project's members.";
const TEAM_NOT_FOUND_FOR_SUGGESTIONS_MESSAGE: &str =
    "This team no longer exists in this project. Reload the page and pick another team.";
const INVITE_SUGGESTIONS_LIMIT: usize = 10;
const INVITE_SUGGESTIONS_SERVER_LIMIT: usize = 5;
const TEAM_MEMBER_PAGE_SIZE: u32 = 1_000;

pub(super) const MAX_MEMBERSHIPS_PER_SIGN_UP_READ: usize = 100;
pub(super) const MAX_PEOPLE_PER_INVITATION_EMAILS_READ: usize = 100;
pub(super) const MAX_PEOPLE_PER_PROJECT_REMOVAL_REACH: usize = 100;
pub(super) const PROJECT_MEMBER_SEARCH_LIMIT: usize = 5;

pub(super) fn read_project_member_search_text(
    payload: &Map<String, Value>,
) -> Result<String, DomainError> {
    let raw = payload.get("text").and_then(Value::as_str).ok_or_else(|| {
        DomainError::BadData("Send what was typed as text, a string.".to_string())
    })?;
    let cut: String = raw.trim().chars().take(100).collect();
    let text = cut.trim().to_string();
    if text.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    Ok(text)
}

pub(super) fn rank_project_member_match(
    name: &str,
    email: Option<&str>,
    needle: &str,
) -> (u8, String) {
    let n_lower = name.to_ascii_lowercase();
    let e_lower = email.map(str::to_ascii_lowercase).unwrap_or_default();
    let score = if n_lower == needle || (!e_lower.is_empty() && e_lower == needle) {
        0
    } else if n_lower.starts_with(needle) || (!e_lower.is_empty() && e_lower.starts_with(needle)) {
        1
    } else {
        2
    };
    let sort_key = if !n_lower.is_empty() {
        n_lower
    } else {
        e_lower
    };
    (score, sort_key)
}

/// Evaluates whether `caller_props` may read `"TeamMember"` rows selecting the requested
/// `user_columns` (`["name"]` or `["name", "email"]`) through `PgService` / `RbacEngine`
/// (exact mirror of Node `ProjectMemberSearch.mayReadMembers`, `#16544`).
fn may_read_members_pg(
    service: &PgService,
    tm_table: &'static PgTableDescriptor,
    project_id: &str,
    caller_props: &InteractionProps,
    user_columns: &[&str],
) -> Result<bool, DomainError> {
    if caller_props.is_root || caller_props.is_master_admin {
        return Ok(true);
    }
    let mut user_select = Map::new();
    user_select.insert("_id".to_string(), Value::Bool(true));
    for col in user_columns {
        user_select.insert((*col).to_string(), Value::Bool(true));
    }
    let mut select = Map::new();
    select.insert("user".to_string(), Value::Object(user_select));
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    match service.rbac().check_query_permissions(
        tm_table,
        &query,
        Some(&select),
        None,
        caller_props,
        DatabaseRequestType::Read,
        None,
    ) {
        Ok(_) => Ok(true),
        Err(err) if is_read_refusal(&err) || matches!(err, DbError::BadData(_)) => Ok(false),
        Err(err) => Err(DomainError::from(err)),
    }
}

fn extract_nested_text(row: &PgRow, rel: &str, field: &str) -> String {
    let Some(Value::Object(obj)) = row.get(rel) else {
        return String::new();
    };
    match obj.get(field) {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Object(wrapped)) => wrapped
            .get("value")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_string(),
        _ => String::new(),
    }
}

fn row_bool(row: &PgRow, col: &str) -> bool {
    row.get(col).and_then(Value::as_bool).unwrap_or(false)
}

/// Searches visible project members for `props` matching `text`, enforcing `TeamMember`
/// table/block/Owned/label RBAC and `User.email` column read permissions (`#16544`).
async fn search_project_members_for_caller(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    text: &str,
    limit: usize,
    include_in_memory_without_user_id: bool,
) -> Result<Vec<(String, String, Option<String>)>, DomainError> {
    let needle = text.to_ascii_lowercase();
    let mut best_by_user: HashMap<String, (String, String, Option<String>)> = HashMap::new();

    if let Some(pool) = state.store.pg_pool() {
        let tm_table = find_table("TeamMember").ok_or_else(|| {
            DomainError::Internal("TeamMember table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, props, project_id).await?;
        let service = pg_service_for_read(state, pool);
        if !may_read_members_pg(&service, tm_table, project_id, &caller_props, &["name"])? {
            return Err(DomainError::NotAuthorized(
                CANNOT_SEE_MEMBERS_MESSAGE.to_string(),
            ));
        }
        let can_see_emails = may_read_members_pg(
            &service,
            tm_table,
            project_id,
            &caller_props,
            &["name", "email"],
        )?;

        let mut user_select = Map::new();
        user_select.insert("_id".to_string(), Value::Bool(true));
        user_select.insert("name".to_string(), Value::Bool(true));
        if can_see_emails {
            user_select.insert("email".to_string(), Value::Bool(true));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        select.insert("inviteeName".to_string(), Value::Bool(true));
        if can_see_emails {
            select.insert("inviteeEmail".to_string(), Value::Bool(true));
        }
        select.insert("user".to_string(), Value::Object(user_select));

        let mut skip: u64 = 0;
        loop {
            let mut query = Map::new();
            query.insert(
                "projectId".to_string(),
                Value::String(project_id.to_string()),
            );
            let found = match service
                .find_by(
                    tm_table,
                    query,
                    Some(&select),
                    None,
                    skip,
                    TEAM_MEMBER_PAGE_SIZE,
                    &caller_props,
                    false,
                )
                .await
            {
                Ok(page) => page,
                Err(err) if is_read_refusal(&err) => {
                    return Err(DomainError::NotAuthorized(
                        CANNOT_SEE_MEMBERS_MESSAGE.to_string(),
                    ));
                }
                Err(err) => return Err(DomainError::from(err)),
            };
            let count = found.rows.len();
            for row in found.rows {
                let Some(uid_str) = extract_row_uuid(row.get("userId")) else {
                    continue;
                };
                let accepted = row_bool(&row, "hasAcceptedInvitation");
                let visible_name = if accepted {
                    extract_nested_text(&row, "user", "name")
                } else {
                    extract_row_text(&row, "inviteeName").trim().to_string()
                };
                let visible_email = if !can_see_emails {
                    None
                } else if accepted {
                    let em = extract_nested_text(&row, "user", "email");
                    (!em.is_empty()).then_some(em)
                } else {
                    let inv = extract_row_text(&row, "inviteeEmail").trim().to_string();
                    if !inv.is_empty() {
                        Some(inv)
                    } else {
                        let em = extract_nested_text(&row, "user", "email");
                        (!em.is_empty()).then_some(em)
                    }
                };
                let name_matches = visible_name.to_ascii_lowercase().contains(&needle);
                let email_matches = can_see_emails
                    && visible_email
                        .as_deref()
                        .is_some_and(|e| e.to_ascii_lowercase().contains(&needle));
                if !name_matches && !email_matches {
                    continue;
                }
                let key = uid_str.to_ascii_lowercase();
                best_by_user
                    .entry(key)
                    .and_modify(|(_, existing_name, existing_email)| {
                        if existing_name.is_empty() && !visible_name.is_empty() {
                            *existing_name = visible_name.clone();
                        }
                        if existing_email.is_none() && visible_email.is_some() {
                            *existing_email = visible_email.clone();
                        }
                    })
                    .or_insert((uid_str, visible_name, visible_email));
            }
            if count < TEAM_MEMBER_PAGE_SIZE as usize {
                break;
            }
            skip = skip.saturating_add(u64::from(TEAM_MEMBER_PAGE_SIZE));
        }
    } else {
        let can_see = props.is_root
            || props.is_master_admin
            || holds_any_of(props, project_id, TEAM_MEMBER_READ_PERMISSIONS);
        if !can_see {
            return Err(DomainError::NotAuthorized(
                CANNOT_SEE_MEMBERS_MESSAGE.to_string(),
            ));
        }
        let members = state.store.list_team_members_in_project(project_id).await?;
        for m in members {
            let uid = match m.user_id.as_deref().filter(|u| !u.trim().is_empty()) {
                Some(u) => u,
                None if include_in_memory_without_user_id => m.id.as_str(),
                None => continue,
            };
            let name_trim = m.name.trim().to_string();
            let email_trim = (!m.email.trim().is_empty()).then(|| m.email.trim().to_string());
            let name_matches = name_trim.to_ascii_lowercase().contains(&needle);
            let email_matches = email_trim
                .as_deref()
                .is_some_and(|e| e.to_ascii_lowercase().contains(&needle));
            if !name_matches && !email_matches {
                continue;
            }
            let key = uid.to_ascii_lowercase();
            best_by_user
                .entry(key)
                .and_modify(|(_, existing_name, existing_email)| {
                    if existing_name.is_empty() && !name_trim.is_empty() {
                        *existing_name = name_trim.clone();
                    }
                    if existing_email.is_none() && email_trim.is_some() {
                        *existing_email = email_trim.clone();
                    }
                })
                .or_insert((uid.to_string(), name_trim, email_trim));
        }
    }

    let mut ranked: Vec<(String, String, Option<String>)> = best_by_user.into_values().collect();
    ranked.sort_by(|a, b| {
        rank_project_member_match(&a.1, a.2.as_deref(), &needle).cmp(&rank_project_member_match(
            &b.1,
            b.2.as_deref(),
            &needle,
        ))
    });
    ranked.truncate(limit);
    Ok(ranked)
}

pub(super) async fn search_members(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;
    let text = read_project_member_search_text(&payload)?;

    let ranked = search_project_members_for_caller(
        &state,
        &props,
        &project_id,
        &text,
        PROJECT_MEMBER_SEARCH_LIMIT,
        false,
    )
    .await?;

    let members_json: Vec<Value> = ranked
        .into_iter()
        .map(|(user_id, name, email)| {
            let mut obj = Map::new();
            obj.insert("userId".to_string(), json!(user_id));
            obj.insert("name".to_string(), json!(name));
            if let Some(em) = email {
                obj.insert("email".to_string(), json!(em));
            }
            Value::Object(obj)
        })
        .collect();

    Ok(no_cache_json(json!({ "members": members_json })))
}

pub(super) fn parse_invite_suggestions_request(
    payload: &Map<String, Value>,
) -> Result<(String, Option<String>), DomainError> {
    let raw_text = payload
        .get("text")
        .or_else(|| payload.get("query"))
        .and_then(Value::as_str)
        .ok_or_else(|| {
            DomainError::BadData("Send what was typed as text, a string.".to_string())
        })?;
    let trimmed: String = raw_text.trim().chars().take(100).collect();
    let text = trimmed.trim().to_string();
    if text.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }
    let team_id = match payload.get("teamId") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s.trim().is_empty() => None,
        Some(Value::String(s)) => {
            let parsed = Uuid::parse_str(s.trim()).map_err(|_| {
                DomainError::BadData(
                    "The team to suggest people for must be a team's ID. Leave it out to suggest people for the project."
                        .to_string(),
                )
            })?;
            Some(parsed.to_string())
        }
        Some(_) => {
            return Err(DomainError::BadData(
                "The team to suggest people for must be a team's ID. Leave it out to suggest people for the project."
                    .to_string(),
            ))
        }
    };
    Ok((text, team_id))
}

fn compute_invite_standing_from_pairs(
    memberships: &[(String, bool)],
    team_id: Option<&str>,
) -> &'static str {
    if memberships.is_empty() {
        return "NotInProject";
    }
    if let Some(tid) = team_id {
        let in_team: Vec<&(String, bool)> = memberships
            .iter()
            .filter(|(m_tid, _)| m_tid.eq_ignore_ascii_case(tid))
            .collect();
        if in_team.iter().any(|(_, accepted)| *accepted) {
            return "InThisTeam";
        }
        if !in_team.is_empty() {
            return "InvitedToThisTeam";
        }
    }
    if memberships.iter().any(|(_, accepted)| *accepted) {
        "Member"
    } else {
        "Invited"
    }
}

async fn validate_invite_suggestion_team(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    team_id: &str,
) -> Result<(), DomainError> {
    if let Some(pool) = state.store.pg_pool() {
        let team_table = find_table("Team")
            .ok_or_else(|| DomainError::Internal("Team table missing from schema.".to_string()))?;
        let caller_props = enrich_props_for_project(pool, props, project_id).await?;
        let service = pg_service_for_read(state, pool);
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert("_id".to_string(), Value::String(team_id.to_string()));
        let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
        let found = match service
            .find_by(
                team_table,
                query,
                Some(&id_select),
                None,
                0,
                1,
                &caller_props,
                false,
            )
            .await
        {
            Ok(page) => page.rows,
            Err(err) if is_read_refusal(&err) => Vec::new(),
            Err(err) => return Err(DomainError::from(err)),
        };
        if found.is_empty() {
            return Err(DomainError::BadData(
                TEAM_NOT_FOUND_FOR_SUGGESTIONS_MESSAGE.to_string(),
            ));
        }
        return Ok(());
    }
    let exists = state
        .store
        .list_teams_in_project(project_id)
        .await?
        .iter()
        .any(|t| t.id.eq_ignore_ascii_case(team_id));
    if !exists {
        return Err(DomainError::BadData(
            TEAM_NOT_FOUND_FOR_SUGGESTIONS_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

async fn may_find_server_accounts_for_invite(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
) -> Result<bool, DomainError> {
    if state.config.billing_enabled {
        return Ok(false);
    }
    if props.is_master_admin {
        return Ok(true);
    }
    // Never suggest server-wide accounts to API keys or non-human callers
    // (Node `InviteSuggestions.mayFindServerAccounts`).
    if assert_authenticated_user(props).is_err() || props.api_key_id.is_some() {
        return Ok(false);
    }
    let may_invite = if let Some(pool) = state.store.pg_pool() {
        let tm_table = find_table("TeamMember").ok_or_else(|| {
            DomainError::Internal("TeamMember table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, props, project_id).await?;
        let service = pg_service_for_read(state, pool);
        let held = RbacEngine::held_permissions_for(&caller_props, Some(project_id));
        service
            .rbac()
            .check_table_permission(tm_table, &caller_props, DatabaseRequestType::Create, &held)
            .is_ok()
    } else {
        holds_any_of(props, project_id, TEAM_MEMBER_CREATE_PERMISSIONS)
    };
    if !may_invite {
        return Ok(false);
    }
    let global = state.store.get_global_config().await?;
    Ok(global.suggest_server_accounts_when_inviting)
}

async fn load_visible_memberships_for_standings(
    state: &CoreDomainState,
    props: &InteractionProps,
    project_id: &str,
    user_ids: &[String],
) -> Result<HashMap<String, Vec<(String, bool)>>, DomainError> {
    let mut by_user: HashMap<String, Vec<(String, bool)>> = HashMap::new();
    if user_ids.is_empty() {
        return Ok(by_user);
    }
    if let Some(pool) = state.store.pg_pool() {
        let tm_table = find_table("TeamMember").ok_or_else(|| {
            DomainError::Internal("TeamMember table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, props, project_id).await?;
        let service = pg_service_for_read(state, pool);
        let id_vals: Vec<Value> = user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .map(|u| Value::String(u.to_string()))
            .collect();
        if id_vals.is_empty() {
            return Ok(by_user);
        }
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert(
            "userId".to_string(),
            json!({ "_type": "Includes", "value": id_vals }),
        );
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("teamId".to_string(), Value::Bool(true));
        select.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
        let found = match service
            .find_by(
                tm_table,
                query,
                Some(&select),
                None,
                0,
                TEAM_MEMBER_PAGE_SIZE,
                &caller_props,
                false,
            )
            .await
        {
            Ok(page) => page.rows,
            Err(err) if is_read_refusal(&err) => Vec::new(),
            Err(err) => return Err(DomainError::from(err)),
        };
        for row in found {
            let Some(uid) = extract_row_uuid(row.get("userId")) else {
                continue;
            };
            let tid = extract_row_uuid(row.get("teamId")).unwrap_or_default();
            let accepted = row_bool(&row, "hasAcceptedInvitation");
            by_user.entry(uid).or_default().push((tid, accepted));
        }
        return Ok(by_user);
    }

    let wanted: HashSet<String> = user_ids.iter().map(|s| s.to_ascii_lowercase()).collect();
    for m in state.store.list_team_members_in_project(project_id).await? {
        let uid = m
            .user_id
            .as_deref()
            .filter(|u| !u.trim().is_empty())
            .unwrap_or(m.id.as_str())
            .to_ascii_lowercase();
        if wanted.contains(&uid) {
            by_user
                .entry(uid)
                .or_default()
                .push((m.team_id, m.has_accepted_invitation));
        }
    }
    Ok(by_user)
}

pub(super) async fn build_invite_suggestions(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    query: &str,
    team_id: Option<&str>,
) -> Result<Value, DomainError> {
    let needle = query.trim().to_ascii_lowercase();
    if needle.chars().count() < 2 {
        return Err(DomainError::BadData(
            MEMBER_SEARCH_TOO_SHORT_MESSAGE.to_string(),
        ));
    }

    // 1. Enforce member-read RBAC (`ProjectMemberSearch.canSeeMembers`) and fetch
    //    only project people whose email the caller may see (`#16544`).
    let project_matches = search_project_members_for_caller(
        state,
        props,
        project_id,
        query,
        INVITE_SUGGESTIONS_LIMIT,
        true,
    )
    .await?;

    // 2. Validate that `teamId` belongs to `project_id` and is readable by the caller.
    if let Some(tid) = team_id {
        validate_invite_suggestion_team(state, props, project_id, tid).await?;
    }

    let mut seen_emails = HashSet::new();
    let mut seen_user_ids = HashSet::new();
    let mut candidates: Vec<(String, String, String)> = Vec::new();

    for (user_id, name, maybe_email) in project_matches {
        if candidates.len() >= INVITE_SUGGESTIONS_LIMIT {
            break;
        }
        let Some(email_raw) = maybe_email else {
            continue;
        };
        let email = email_raw.trim().to_ascii_lowercase();
        if email.is_empty() || !seen_emails.insert(email.clone()) {
            continue;
        }
        seen_user_ids.insert(user_id.to_ascii_lowercase());
        candidates.push((user_id, name, email));
    }

    // 3. On self-hosted servers (never Cloud), suggest other server accounts only for
    //    master admins, or for signed-in human members with unblocked CreateTeamMember
    //    when `suggestServerAccountsWhenInviting` is enabled (#9744, #16544).
    if candidates.len() < INVITE_SUGGESTIONS_LIMIT
        && may_find_server_accounts_for_invite(state, props, project_id).await?
    {
        let mut added_server = 0usize;
        for user in state.store.list_users().await? {
            if candidates.len() >= INVITE_SUGGESTIONS_LIMIT
                || added_server >= INVITE_SUGGESTIONS_SERVER_LIMIT
            {
                break;
            }
            let uid_lower = user.id.to_ascii_lowercase();
            let email = user.email.trim().to_ascii_lowercase();
            if email.is_empty()
                || seen_user_ids.contains(&uid_lower)
                || seen_emails.contains(&email)
            {
                continue;
            }
            let name = user.name.trim().to_string();
            if !email.contains(&needle) && !name.to_ascii_lowercase().contains(&needle) {
                continue;
            }
            seen_user_ids.insert(uid_lower);
            seen_emails.insert(email.clone());
            added_server += 1;
            candidates.push((user.id, name, email));
        }
    }

    let candidate_ids: Vec<String> = candidates.iter().map(|(uid, _, _)| uid.clone()).collect();
    let standings_by_user =
        load_visible_memberships_for_standings(state, props, project_id, &candidate_ids).await?;

    let people: Vec<Value> = candidates
        .into_iter()
        .map(|(user_id, name, email)| {
            let standing = standings_by_user
                .get(&user_id.to_ascii_lowercase())
                .map(|rows| compute_invite_standing_from_pairs(rows, team_id))
                .unwrap_or("NotInProject");
            json!({
                "userId": user_id,
                "name": name,
                "email": email,
                "standing": standing,
            })
        })
        .collect();

    Ok(json!({ "people": people }))
}

pub(super) async fn invite_suggestions(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    // Any principal of the project, a project API key too (Node's
    // `TeamMemberAPI`).
    assert_authenticated_project_principal(&props, &project_id)?;
    let (text, team_id) = parse_invite_suggestions_request(&payload)?;
    Ok(no_cache_json(
        build_invite_suggestions(&state, &props, &project_id, &text, team_id.as_deref()).await?,
    ))
}

pub(super) async fn invite_suggestions_in_project(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let project_id = Uuid::parse_str(id.trim())
        .map(|u| u.to_string())
        .map_err(|_| {
            DomainError::BadData(
                "The project to suggest people for must be a project's ID. Open the project from the Projects list, then try again."
                    .to_string(),
            )
        })?;
    let payload = parse_json_object(&body)?;
    // The Admin Dashboard's invitation forms, which work in no project: the
    // project is the one the path names and never the request's tenant (as
    // a tenant, a project that is gone would answer 405), and the caller is
    // a master administrator (Node's TeamMemberAPI).
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_master_admin(&props)?;
    let (text, team_id) = parse_invite_suggestions_request(&payload)?;
    if state.store.get_project(&project_id).await?.is_none() {
        return Err(DomainError::NotFound(
            "This project does not exist. It may have been deleted: open another one from the Projects list."
                .to_string(),
        ));
    }
    Ok(no_cache_json(
        build_invite_suggestions(&state, &props, &project_id, &text, team_id.as_deref()).await?,
    ))
}

pub(super) async fn invitation_link(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // The link claims the account at the invited address, so it is a master
    // administrator's to hand out and nobody else's - not even a project
    // owner's (Node's TeamMemberAPI: MasterAdminAuthorization, works with or
    // without a tenant header).
    assert_master_admin(&props)?;

    let team_member_id = payload
        .get("teamMemberId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let requested_project_id = payload
        .get("projectId")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    let requested_email = payload
        .get("email")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");

    let member = if team_member_id.is_empty()
        && !requested_project_id.is_empty()
        && Uuid::parse_str(requested_project_id).is_ok()
        && !requested_email.is_empty()
        && requested_email.contains('@')
    {
        let project_id = parse_uuid(requested_project_id, "Invalid projectId.")?;
        let user = state
            .store
            .find_user_by_email(requested_email)
            .await?
            .ok_or_else(|| DomainError::BadData(INVITATION_NOT_IN_PROJECT_MESSAGE.to_string()))?;
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        let pending = members.iter().find(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&user.id))
                && !m.has_accepted_invitation
        });
        let accepted = members.iter().find(|m| {
            m.user_id
                .as_deref()
                .is_some_and(|u| u.eq_ignore_ascii_case(&user.id))
                && m.has_accepted_invitation
        });
        pending
            .or(accepted)
            .cloned()
            .ok_or_else(|| DomainError::BadData(INVITATION_NOT_IN_PROJECT_MESSAGE.to_string()))?
    } else {
        if team_member_id.is_empty() {
            return Err(DomainError::BadData(
                "Team member ID is required.".to_string(),
            ));
        }
        let member_uuid = parse_uuid(team_member_id, "Team member ID is required.")?;
        state
            .store
            .get_team_member(&member_uuid)
            .await?
            .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?
    };

    let user_id = member
        .user_id
        .as_deref()
        .filter(|id| !id.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?;
    let user = state
        .store
        .get_user(user_id)
        .await?
        .filter(|u| !u.email.trim().is_empty())
        .ok_or_else(|| DomainError::BadData("This invitation was not found.".to_string()))?;

    let is_registered = user.password_hash.as_deref().is_some_and(|h| !h.is_empty());
    let is_accepted = member.has_accepted_invitation;
    let email = user.email.trim().to_ascii_lowercase();
    let origin = format!(
        "{}{}",
        state.config.http_protocol.as_prefix(),
        state.config.host
    );

    let link = if is_registered {
        format!("{origin}/accounts")
    } else {
        let token = Uuid::new_v4().to_string();
        let now_ms = state.now_ms();
        let expires_at_ms =
            now_ms.saturating_add(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS.saturating_mul(86_400_000));
        state
            .store
            .save_registration_token(&user.id, &email, &token, expires_at_ms)
            .await?;
        let expires_at_unix = expires_at_ms / 1_000;
        let signing_key =
            TokenSigningKey::from_encryption_secret(Some(&state.config.encryption_secret));
        let signature = sign_expiring_invitation_token(
            &signing_key,
            &token,
            &member.project_id,
            expires_at_unix,
        );
        let encoded_email = utf8_percent_encode(&email, NON_ALPHANUMERIC);
        format!(
            "{origin}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
        )
    };

    Ok(no_store_json(
        StatusCode::OK,
        json!({
            "link": link,
            "isRegistered": is_registered,
            "isAccepted": is_accepted,
            "email": email,
        }),
    ))
}

pub(super) fn read_uuid_list_field(
    payload: &Map<String, Value>,
    field: &str,
    max: usize,
    invalid_message: &str,
    too_many_message: &str,
) -> Result<Vec<String>, DomainError> {
    let arr = payload
        .get(field)
        .and_then(Value::as_array)
        .ok_or_else(|| DomainError::BadData(invalid_message.to_string()))?;
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for item in arr {
        let Some(s) = item.as_str() else {
            return Err(DomainError::BadData(invalid_message.to_string()));
        };
        let Ok(u) = Uuid::parse_str(s.trim()) else {
            return Err(DomainError::BadData(invalid_message.to_string()));
        };
        let lower = u.to_string().to_ascii_lowercase();
        if seen.insert(lower.clone()) {
            unique.push(lower);
        }
    }
    if unique.len() > max {
        return Err(DomainError::BadData(too_many_message.to_string()));
    }
    Ok(unique)
}

pub(super) async fn not_signed_up(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // Whether an address has an account on this server is the server's to
    // tell, not a project's: master administrators only, works with or without
    // a tenant header (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;

    let team_member_ids = read_uuid_list_field(
        &payload,
        "teamMemberIds",
        MAX_MEMBERSHIPS_PER_SIGN_UP_READ,
        "Team member IDs are required.",
        "Ask about at most 100 memberships at a time.",
    )?;
    if team_member_ids.is_empty() {
        return Ok(no_cache_json(json!({ "teamMemberIds": [] })));
    }

    let mut not_signed_up_ids: Vec<String> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let parsed: Vec<Uuid> = team_member_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let rows: Vec<Uuid> = sqlx::query_scalar(
            r#"SELECT tm."_id"
               FROM "TeamMember" tm
               INNER JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."_id" = ANY($1::uuid[])
                 AND tm."deletedAt" IS NULL
                 AND (u."password" IS NULL OR btrim(u."password") = '')"#,
        )
        .bind(&parsed)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;
        let match_set: HashSet<String> = rows
            .into_iter()
            .map(|u| u.to_string().to_ascii_lowercase())
            .collect();
        for id in &team_member_ids {
            if match_set.contains(id) {
                not_signed_up_ids.push(id.clone());
            }
        }
    } else {
        for id in &team_member_ids {
            if let Some(m) = state.store.get_team_member(id).await? {
                let has_password = if let Some(uid) = m.user_id.as_deref() {
                    state
                        .store
                        .get_user(uid)
                        .await?
                        .and_then(|u| u.password_hash)
                        .is_some_and(|h| !h.trim().is_empty())
                } else {
                    m.has_signed_up
                };
                if !has_password && !m.has_signed_up {
                    not_signed_up_ids.push(m.id.to_ascii_lowercase());
                }
            }
        }
    }

    Ok(no_cache_json(json!({ "teamMemberIds": not_signed_up_ids })))
}

pub(super) async fn invitation_emails_not_sent(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let user_ids = read_uuid_list_field(
        &payload,
        "userIds",
        MAX_PEOPLE_PER_INVITATION_EMAILS_READ,
        "Name the people to ask about by user ID.",
        "Ask about at most 100 people at a time.",
    )?;
    if user_ids.is_empty() {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    let mut people: Vec<Value> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let email_log_table = find_table("EmailLog").ok_or_else(|| {
            DomainError::Internal("EmailLog table missing from schema.".to_string())
        })?;
        let caller_props = enrich_props_for_project(pool, &props, &project_id).await?;
        let service = pg_service_for_read(&state, pool);
        let id_vals: Vec<Value> = user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s.trim()).ok())
            .map(|u| Value::String(u.to_string()))
            .collect();
        if id_vals.is_empty() {
            return Ok(no_cache_json(json!({ "people": [] })));
        }
        let mut query = Map::new();
        query.insert(
            "projectId".to_string(),
            Value::String(project_id.to_string()),
        );
        query.insert(
            "userId".to_string(),
            json!({ "_type": "Includes", "value": id_vals }),
        );
        for col in EMAIL_LOG_RECORD_COLUMNS {
            query.insert((*col).to_string(), json!({ "_type": "IsNull" }));
        }
        let mut select = Map::new();
        select.insert("_id".to_string(), Value::Bool(true));
        select.insert("userId".to_string(), Value::Bool(true));
        select.insert("status".to_string(), Value::Bool(true));
        select.insert("statusMessage".to_string(), Value::Bool(true));
        select.insert("templateType".to_string(), Value::Bool(true));
        select.insert("createdAt".to_string(), Value::Bool(true));
        let mut sort = Map::new();
        sort.insert("createdAt".to_string(), Value::String("DESC".to_string()));
        let limit = u32::try_from(user_ids.len().saturating_mul(10)).unwrap_or(1_000);

        let rows = match service
            .find_by(
                email_log_table,
                query,
                Some(&select),
                Some(&sort),
                0,
                limit,
                &caller_props,
                false,
            )
            .await
        {
            Ok(page) => page.rows,
            Err(err) if is_read_refusal(&err) => {
                return Ok(no_cache_json(json!({ "people": [] })));
            }
            Err(err) => return Err(DomainError::from(err)),
        };

        let mut seen: HashSet<String> = HashSet::new();
        for row in rows {
            let tpl = extract_row_text(&row, "templateType");
            if !tpl.is_empty() && tpl != "InviteMember" && tpl != "InviteMember.hbs" {
                continue;
            }
            let Some(uid_lower) = extract_row_uuid(row.get("userId")) else {
                continue;
            };
            if !seen.insert(uid_lower.clone()) {
                continue;
            }
            let status = extract_row_text(&row, "status");
            if status != "Error" && status != "Bounced" {
                continue;
            }
            let status_message = extract_row_text(&row, "statusMessage").trim().to_string();
            let mut obj = Map::new();
            obj.insert("userId".to_string(), json!(uid_lower));
            obj.insert("statusMessage".to_string(), json!(status_message));
            if status == "Bounced" {
                obj.insert("isBounced".to_string(), json!(true));
            }
            people.push(Value::Object(obj));
        }
    } else {
        let can_read_email_logs = props.is_root
            || props.is_master_admin
            || holds_any_of(&props, &project_id, EMAIL_LOG_READ_PERMISSIONS);
        if !can_read_email_logs {
            return Ok(no_cache_json(json!({ "people": [] })));
        }
        let asked: HashSet<String> = user_ids.iter().cloned().collect();
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        let mut seen: HashSet<String> = HashSet::new();
        for m in members {
            let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
                continue;
            };
            if !asked.contains(&uid) || m.has_accepted_invitation || m.invitation_email_sent {
                continue;
            }
            if seen.insert(uid.clone()) {
                people.push(json!({
                    "userId": uid,
                    "statusMessage": "",
                }));
            }
        }
    }

    Ok(no_cache_json(json!({ "people": people })))
}

pub(super) async fn invitation_emails_not_sent_in_projects(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    // The Admin Dashboard's question, across every project: master
    // administrators only (Node's TeamMemberAPI: MasterAdminAuthorization).
    assert_master_admin(&props)?;

    let raw_invitees = payload
        .get("invitees")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            )
        })?;
    let mut seen_pairs: HashSet<(String, String)> = HashSet::new();
    let mut pairs: Vec<(String, String)> = Vec::new();
    for entry in raw_invitees {
        let Some(obj) = entry.as_object() else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let Some(pid_raw) = obj.get("projectId").and_then(Value::as_str) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let Some(uid_raw) = obj.get("userId").and_then(Value::as_str) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let (Ok(pid), Ok(uid)) = (
            Uuid::parse_str(pid_raw.trim()),
            Uuid::parse_str(uid_raw.trim()),
        ) else {
            return Err(DomainError::BadData(
                "Name the people to ask about by project ID and user ID.".to_string(),
            ));
        };
        let pair = (
            pid.to_string().to_ascii_lowercase(),
            uid.to_string().to_ascii_lowercase(),
        );
        if seen_pairs.insert(pair.clone()) {
            pairs.push(pair);
        }
    }
    if pairs.len() > MAX_PEOPLE_PER_INVITATION_EMAILS_READ {
        return Err(DomainError::BadData(
            "Ask about at most 100 people at a time.".to_string(),
        ));
    }
    if pairs.is_empty() {
        return Ok(no_cache_json(json!({ "invitees": [] })));
    }

    let mut invitees: Vec<Value> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let mut pids: Vec<Uuid> = Vec::new();
        let mut uids: Vec<Uuid> = Vec::new();
        let mut pid_set: HashSet<Uuid> = HashSet::new();
        let mut uid_set: HashSet<Uuid> = HashSet::new();
        for (p, u) in &pairs {
            if let Ok(pu) = Uuid::parse_str(p) {
                if pid_set.insert(pu) {
                    pids.push(pu);
                }
            }
            if let Ok(uu) = Uuid::parse_str(u) {
                if uid_set.insert(uu) {
                    uids.push(uu);
                }
            }
        }
        let limit = i64::try_from(
            pids.len()
                .saturating_mul(uids.len())
                .min(MAX_PEOPLE_PER_INVITATION_EMAILS_READ)
                .saturating_mul(10),
        )
        .unwrap_or(1_000);
        let rows = sqlx::query(
            r#"SELECT "projectId", "userId", "status", "statusMessage"
               FROM "EmailLog"
               WHERE "projectId" = ANY($1::uuid[])
                 AND "userId" = ANY($2::uuid[])
                 AND ("templateType" IS NULL OR "templateType" IN ('InviteMember', 'InviteMember.hbs'))
                 AND "incidentId" IS NULL
                 AND "alertId" IS NULL
                 AND "monitorId" IS NULL
                 AND "scheduledMaintenanceId" IS NULL
                 AND "statusPageId" IS NULL
                 AND "statusPageAnnouncementId" IS NULL
                 AND "onCallDutyPolicyId" IS NULL
                 AND "onCallDutyPolicyEscalationRuleId" IS NULL
                 AND "onCallDutyPolicyScheduleId" IS NULL
                 AND "teamId" IS NULL
                 AND "userOnCallLogTimelineId" IS NULL
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT $3"#,
        )
        .bind(&pids)
        .bind(&uids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut seen: HashSet<(String, String)> = HashSet::new();
        for row in rows {
            let (Some(pid), Some(uid)): (Option<Uuid>, Option<Uuid>) = (
                row.try_get("projectId").ok().flatten(),
                row.try_get("userId").ok().flatten(),
            ) else {
                continue;
            };
            let key = (
                pid.to_string().to_ascii_lowercase(),
                uid.to_string().to_ascii_lowercase(),
            );
            if !seen_pairs.contains(&key) || !seen.insert(key.clone()) {
                continue;
            }
            let status: String = row
                .try_get::<Option<String>, _>("status")
                .ok()
                .flatten()
                .unwrap_or_default();
            if status != "Error" && status != "Bounced" {
                continue;
            }
            let status_message = row
                .try_get::<Option<String>, _>("statusMessage")
                .ok()
                .flatten()
                .unwrap_or_default()
                .trim()
                .to_string();
            let mut obj = Map::new();
            obj.insert("projectId".to_string(), json!(key.0));
            obj.insert("userId".to_string(), json!(key.1));
            obj.insert("statusMessage".to_string(), json!(status_message));
            if status == "Bounced" {
                obj.insert("isBounced".to_string(), json!(true));
            }
            invitees.push(Value::Object(obj));
        }
    } else {
        let all = state.store.list_all_team_members().await?;
        let mut seen: HashSet<(String, String)> = HashSet::new();
        for m in all {
            if m.has_accepted_invitation || m.invitation_email_sent {
                continue;
            }
            let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
                continue;
            };
            let key = (m.project_id.to_ascii_lowercase(), uid);
            if seen_pairs.contains(&key) && seen.insert(key.clone()) {
                invitees.push(json!({
                    "projectId": key.0,
                    "userId": key.1,
                    "statusMessage": "",
                }));
            }
        }
    }

    Ok(no_cache_json(json!({ "invitees": invitees })))
}

pub(super) fn build_invitation_mail_service(
    state: &CoreDomainState,
    pool: &PgPool,
    home_url: &str,
) -> Arc<MailService> {
    let pg_cfg = PgServiceConfig {
        encryption_secret: state.config.encryption_secret.clone(),
        previous_encryption_secret: state.config.previous_encryption_secret.clone(),
        ..PgServiceConfig::without_key()
    };
    let pg_service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        pg_cfg,
    ));
    let store = Arc::new(
        PgEmailStore::new(pg_service)
            .with_enterprise_features(Arc::clone(&state.enterprise_features)),
    );
    let transports = Arc::new(ProviderMailTransports::new(
        Arc::new(LocalCacheBackend::new(16)),
        EgressPolicy::new(true),
    ));
    let env = EnvSource::from_process_env().unwrap_or_default();
    let values: BTreeMap<String, String> = SERVER_EMAIL_ENVIRONMENT_VARIABLES
        .iter()
        .filter_map(|&name| Some((name.to_string(), env.get(name)?.to_string())))
        .collect();
    let env_reading = read_server_email_environment(&values);
    let render_settings = EmailRenderSettings {
        branding: None,
        is_billing_enabled: state.config.billing_enabled,
        server_support_email: None,
        year: None,
    };
    Arc::new(MailService::new(
        store,
        transports,
        env_reading,
        render_settings,
        format!("{home_url}/admin"),
    ))
}

pub(super) async fn resend_invitation(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let member_id = parse_uuid(&id, "Invalid team member ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "CreateTeamMember"],
        "You do not have permission to resend team invitations.",
    )?;
    let mut member = state
        .store
        .get_team_member(&member_id)
        .await?
        .filter(|m| m.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound("Team member invitation not found.".to_string()))?;
    // Held to what inviting them to that team is held to (Node's
    // `TeamMemberService.resendInvitation`): the inviter could grant every row of the team,
    // which joining it hands the invitee. The in-memory store keeps no team permissions.
    if let Some(pool) = state.store.pg_pool() {
        let service = ou_db_pg::PgService::new(
            Arc::new(ou_db_pg::SqlxPgExecutor::new(pool.clone(), None)),
            ou_db_pg::PgServiceConfig::without_key(),
        );
        ou_db_pg::grant_ceiling::assert_can_grant_team_permissions(
            &service,
            &member.team_id,
            &project_id,
            &props,
        )
        .await?;
    }
    if member.has_accepted_invitation {
        return Err(DomainError::BadData(
            "This user has already accepted the invitation.".to_string(),
        ));
    }

    let user = match member.user_id.as_deref() {
        Some(uid) if !uid.trim().is_empty() => state.store.get_user(uid).await?,
        _ => None,
    };
    let to_email = if !member.email.trim().is_empty() {
        member.email.trim().to_ascii_lowercase()
    } else {
        user.as_ref()
            .map(|u| u.email.trim().to_ascii_lowercase())
            .unwrap_or_default()
    };

    // Enforce Node's per-project and global invitation limits (`assertTeamMaySend`)
    // before sending or marking the resend sent.
    let invitation_permit = if to_email.is_empty() {
        None
    } else {
        Some(
            state
                .message_limits
                .assert_project_may_invite(&project_id, &to_email)
                .await
                .map_err(domain_error_from_auth)?,
        )
    };

    let Some(pool) = state.store.pg_pool() else {
        // In-memory unit tests without a live PG/mail configuration preserve the legacy
        // local state update.
        member.invitation_email_sent = true;
        if let Err(err) = state.store.upsert_team_member(member.clone()).await {
            if let Some(permit) = invitation_permit {
                state.message_limits.give_back_invitation(permit).await;
            }
            return Err(err);
        }
        return Ok(Json(json!({
            "teamMemberId": member.id,
            "email": member.email,
            "sent": true,
        })));
    };

    let sent = if to_email.is_empty() {
        false
    } else {
        let project_name = match state.store.get_project(&project_id).await {
            Ok(project) => project
                .map(|p| p.name)
                .filter(|n| !n.trim().is_empty())
                .unwrap_or_else(|| "OneUptime".to_string()),
            Err(err) => {
                if let Some(permit) = invitation_permit {
                    state.message_limits.give_back_invitation(permit).await;
                }
                return Err(err);
            }
        };
        let invited_by_name = match props.user_id.as_deref() {
            Some(uid) if !uid.trim().is_empty() => match state.store.get_user(uid).await {
                Ok(inviter) => inviter.map(|u| u.name).filter(|n| !n.trim().is_empty()),
                Err(err) => {
                    if let Some(permit) = invitation_permit {
                        state.message_limits.give_back_invitation(permit).await;
                    }
                    return Err(err);
                }
            },
            _ => None,
        };
        let home_url = format!(
            "{}{}",
            state.config.http_protocol.as_prefix(),
            state.config.host.trim_end_matches('/')
        );
        let is_registered = user
            .as_ref()
            .and_then(|u| u.password_hash.as_deref())
            .is_some_and(|h| !h.is_empty());
        let register_link = if is_registered {
            format!("{home_url}/accounts")
        } else {
            let token = Uuid::new_v4().to_string();
            let now_ms = state.now_ms();
            let expires_at_ms = now_ms
                .saturating_add(INVITATION_SSO_SIGN_IN_EXPIRY_DAYS.saturating_mul(86_400_000));
            if let Some(ref uid) = member.user_id {
                if let Err(err) = state
                    .store
                    .save_registration_token(uid, &to_email, &token, expires_at_ms)
                    .await
                {
                    if let Some(permit) = invitation_permit {
                        state.message_limits.give_back_invitation(permit).await;
                    }
                    return Err(err);
                }
            }
            let expires_at_unix = expires_at_ms / 1_000;
            let signing_key =
                TokenSigningKey::from_encryption_secret(Some(&state.config.encryption_secret));
            let signature = sign_expiring_invitation_token(
                &signing_key,
                &token,
                &member.project_id,
                expires_at_unix,
            );
            let encoded_email = utf8_percent_encode(&to_email, NON_ALPHANUMERIC);
            format!(
                "{home_url}/accounts/register?email={encoded_email}&token={token}&expires={expires_at_unix}&signature={signature}"
            )
        };

        let mail = build_invitation_mail_service(&state, pool, &home_url);
        let options = EmailSendOptions {
            project_id: Some(project_id.clone()),
            about: EmailAbout {
                user_id: member.user_id.clone(),
                ..EmailAbout::default()
            },
            ..EmailSendOptions::default()
        };
        let params = TeamInvitationEmail {
            to_email: &to_email,
            project_name: &project_name,
            register_link: &register_link,
            home_url: &home_url,
            invited_by_name: invited_by_name.as_deref(),
        };
        match send_team_member_invitation(&mail, &params, &options).await {
            Ok(()) => true,
            Err(err) => {
                tracing::warn!(
                    team_member_id = %member.id,
                    project_id = %project_id,
                    error = %err,
                    "Failed to deliver resent team member invitation email"
                );
                false
            }
        }
    };

    member.invitation_email_sent = sent;
    state.store.upsert_team_member(member.clone()).await?;
    Ok(Json(json!({
        "teamMemberId": member.id,
        "email": to_email,
        "sent": sent,
    })))
}

pub(super) const TEAM_MEMBER_DELETE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "DeleteProjectTeam",
    "RemoveProjectTeamMembers",
    "DeleteTeamMember",
];

pub(super) async fn project_removal_reach(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Response, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_authenticated_project_principal(&props, &project_id)?;

    let user_ids = read_uuid_list_field(
        &payload,
        "userIds",
        MAX_PEOPLE_PER_PROJECT_REMOVAL_REACH,
        "Name the people to ask about by user ID.",
        "Ask about at most 100 people at a time.",
    )?;
    if user_ids.is_empty() || props.is_root || props.is_master_admin {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    if let Some(pool) = state.store.pg_pool() {
        return project_removal_reach_pg(&state, pool, &props, &project_id, &user_ids).await;
    }

    // In-memory store fallback (unit tests without PostgreSQL): honor unlabelled blocks.
    let project_perms = props
        .user_tenant_access_permission
        .get(&project_id)
        .or_else(|| {
            props
                .user_tenant_access_permission
                .get(&project_id.to_ascii_lowercase())
        });
    let mut is_delete_blocked = false;
    let mut has_unscoped_delete = false;
    if let Some(tp) = project_perms {
        for perm in &tp.permissions {
            if TEAM_MEMBER_DELETE_PERMISSIONS.contains(&perm.permission.as_str()) {
                if perm.is_block_permission {
                    if perm.label_ids.is_empty() {
                        is_delete_blocked = true;
                    }
                } else if perm.scope != Some(PermissionScope::Owned) && perm.label_ids.is_empty() {
                    has_unscoped_delete = true;
                }
            }
        }
    }
    if has_unscoped_delete && !is_delete_blocked {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    let can_read_teams = holds_any_of(&props, &project_id, TEAM_MEMBER_READ_PERMISSIONS);
    let asked_set: HashSet<String> = user_ids.iter().cloned().collect();
    let teams = state.store.list_teams_in_project(&project_id).await?;
    let team_name_by_id: HashMap<String, String> = teams
        .into_iter()
        .map(|t| (t.id.to_ascii_lowercase(), t.name))
        .collect();
    let members = state
        .store
        .list_team_members_in_project(&project_id)
        .await?;

    struct ReachAccum {
        team_names: Vec<String>,
        team_ids_seen: HashSet<String>,
        hidden_team_count: usize,
        has_team_in_reach: bool,
    }
    let mut by_user: HashMap<String, ReachAccum> = HashMap::new();
    for m in members {
        let Some(uid) = m.user_id.as_deref().map(str::to_ascii_lowercase) else {
            continue;
        };
        if !asked_set.contains(&uid) {
            continue;
        }
        let acc = by_user.entry(uid).or_insert_with(|| ReachAccum {
            team_names: Vec::new(),
            team_ids_seen: HashSet::new(),
            hidden_team_count: 0,
            has_team_in_reach: false,
        });
        let tid_lower = m.team_id.to_ascii_lowercase();
        if tid_lower.is_empty() {
            acc.hidden_team_count += 1;
        } else if acc.team_ids_seen.insert(tid_lower.clone()) {
            if can_read_teams {
                if let Some(name) = team_name_by_id
                    .get(&tid_lower)
                    .map(|s| s.trim())
                    .filter(|s| !s.is_empty())
                {
                    acc.team_names.push(name.to_string());
                } else {
                    acc.hidden_team_count += 1;
                }
            } else {
                acc.hidden_team_count += 1;
            }
        }
    }

    let mut people: Vec<Value> = Vec::new();
    for uid in &user_ids {
        let Some(mut acc) = by_user.remove(uid) else {
            continue;
        };
        if acc.team_names.is_empty() && acc.hidden_team_count == 0 {
            continue;
        }
        acc.team_names.sort();
        acc.team_names.dedup();
        people.push(json!({
            "userId": uid,
            "teamNames": acc.team_names,
            "hiddenTeamCount": acc.hidden_team_count,
            "hasTeamInReach": acc.has_team_in_reach,
        }));
    }

    Ok(no_cache_json(json!({ "people": people })))
}

/// Evaluates `POST /team-member/project-removal-reach` against PostgreSQL through
/// `PgService` (exact mirror of Node `TeamMemberService.getTeamsOutOfRemovalReach` +
/// `ReadableTeamNames.read`, `#16544`).
async fn project_removal_reach_pg(
    state: &CoreDomainState,
    pool: &PgPool,
    props: &InteractionProps,
    project_id: &str,
    user_ids: &[String],
) -> Result<Response, DomainError> {
    let tm_table = find_table("TeamMember").ok_or_else(|| {
        DomainError::Internal("TeamMember table missing from schema.".to_string())
    })?;
    let team_table = find_table("Team")
        .ok_or_else(|| DomainError::Internal("Team table missing from schema.".to_string()))?;
    let caller_props = enrich_props_for_project(pool, props, project_id).await?;
    let service = pg_service_for_read(state, pool);

    let id_vals: Vec<Value> = user_ids
        .iter()
        .filter_map(|s| Uuid::parse_str(s.trim()).ok())
        .map(|u| Value::String(u.to_string()))
        .collect();
    if id_vals.is_empty() {
        return Ok(no_cache_json(json!({ "people": [] })));
    }
    let mut query = Map::new();
    query.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    query.insert(
        "userId".to_string(),
        json!({ "_type": "Includes", "value": id_vals }),
    );
    let mut root_select = Map::new();
    root_select.insert("_id".to_string(), Value::Bool(true));
    root_select.insert("userId".to_string(), Value::Bool(true));
    root_select.insert("teamId".to_string(), Value::Bool(true));

    let mut root_no_hooks = InteractionProps::root();
    root_no_hooks.ignore_hooks = true;
    let memberships = service
        .find_by(
            tm_table,
            query.clone(),
            Some(&root_select),
            None,
            0,
            10_000,
            &root_no_hooks,
            false,
        )
        .await?
        .rows;
    if memberships.is_empty() {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    // Evaluate caller's exact delete reach (honoring Block, Owned, and label scopes).
    let id_select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let mut delete_probe = DeleteBy::new(query, caller_props.clone());
    delete_probe.limit = 10_000;
    let reachable_rows = match service
        .find_rows_and_hold_delete_to_them(tm_table, &mut delete_probe, &id_select)
        .await
    {
        Ok(rows) => rows,
        Err(err) if is_read_refusal(&err) => Vec::new(),
        Err(err) => return Err(DomainError::from(err)),
    };
    let reachable_ids: HashSet<String> = reachable_rows
        .iter()
        .filter_map(|r| extract_row_uuid(r.get("_id")))
        .collect();

    struct PgReachAccum {
        out_of_reach_team_ids: Vec<Uuid>,
        seen_teams: HashSet<String>,
        memberships_without_team: usize,
        has_team_in_reach: bool,
    }
    let mut by_user: HashMap<String, PgReachAccum> = HashMap::new();
    let mut all_out_of_reach_team_ids: Vec<Uuid> = Vec::new();
    let mut seen_global_teams: HashSet<String> = HashSet::new();

    for row in memberships {
        let (Some(tm_id), Some(uid)) = (
            extract_row_uuid(row.get("_id")),
            extract_row_uuid(row.get("userId")),
        ) else {
            continue;
        };
        let acc = by_user.entry(uid).or_insert_with(|| PgReachAccum {
            out_of_reach_team_ids: Vec::new(),
            seen_teams: HashSet::new(),
            memberships_without_team: 0,
            has_team_in_reach: false,
        });
        if reachable_ids.contains(&tm_id) {
            acc.has_team_in_reach = true;
        } else if let Some(tid_str) = extract_row_uuid(row.get("teamId")) {
            if let Ok(tid_uuid) = Uuid::parse_str(&tid_str) {
                if acc.seen_teams.insert(tid_str.clone()) {
                    acc.out_of_reach_team_ids.push(tid_uuid);
                }
                if seen_global_teams.insert(tid_str) {
                    all_out_of_reach_team_ids.push(tid_uuid);
                }
            } else {
                acc.memberships_without_team += 1;
            }
        } else {
            acc.memberships_without_team += 1;
        }
    }

    // Resolve team names ONLY for teams the caller may read (`ReadableTeamNames.read`).
    let mut team_select = Map::new();
    team_select.insert("_id".to_string(), Value::Bool(true));
    team_select.insert("name".to_string(), Value::Bool(true));
    let readable_teams = if all_out_of_reach_team_ids.is_empty() {
        HashMap::new()
    } else {
        match read_visible_rows_by_ids(
            &service,
            team_table,
            project_id,
            &all_out_of_reach_team_ids,
            &team_select,
            &caller_props,
        )
        .await
        {
            Ok(map) => map,
            Err(err) if is_read_refusal(&err) => HashMap::new(),
            Err(err) => return Err(DomainError::from(err)),
        }
    };

    let mut people: Vec<Value> = Vec::new();
    for uid in user_ids {
        let Some(acc) = by_user.remove(uid) else {
            continue;
        };
        if acc.out_of_reach_team_ids.is_empty() && acc.memberships_without_team == 0 {
            continue;
        }
        let mut team_names: Vec<String> = Vec::new();
        let mut hidden_team_count = acc.memberships_without_team;
        for tid in acc.out_of_reach_team_ids {
            let tid_lower = tid.to_string();
            let readable_name = readable_teams
                .get(&tid_lower)
                .map(|row| extract_row_text(row, "name").trim().to_string())
                .filter(|s| !s.is_empty());
            if let Some(name) = readable_name {
                team_names.push(name);
            } else {
                hidden_team_count += 1;
            }
        }
        team_names.sort();
        team_names.dedup();
        people.push(json!({
            "userId": uid,
            "teamNames": team_names,
            "hiddenTeamCount": hidden_team_count,
            "hasTeamInReach": acc.has_team_in_reach,
        }));
    }

    Ok(no_cache_json(json!({ "people": people })))
}

pub(super) async fn remove_user_from_project(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_authenticated_user(&props)?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    if state.store.pg_pool().is_none() {
        assert_permitted_in_project(
            &props,
            &project_id,
            TEAM_MEMBER_DELETE_PERMISSIONS,
            "You do not have permission to remove users from this project.",
        )?;
    }

    let user_id_raw = payload
        .get("userId")
        .and_then(Value::as_str)
        .ok_or_else(|| DomainError::BadData("userId is required.".to_string()))?;
    let target_uid = parse_uuid(user_id_raw, "Invalid userId.")?;
    let removed =
        remove_user_memberships_for_caller(&state, &project_id, &target_uid, &props).await?;
    Ok(Json(json!({
        "projectId": project_id,
        "userId": target_uid,
        "removedMemberships": removed,
        "numberOfMembershipsDeleted": removed,
    })))
}

pub(super) async fn leave_team(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let member_id = parse_uuid(&id, "Invalid team member ID.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp.clone(), None).await?;
    let caller_id = assert_authenticated_user(&props)?;
    assert_credential_can_write(&props)?;

    let member = state
        .store
        .get_team_member(&member_id)
        .await?
        .ok_or_else(|| DomainError::NotFound("Team membership not found.".to_string()))?;
    if !member
        .user_id
        .as_deref()
        .is_some_and(|u| u.eq_ignore_ascii_case(&caller_id))
    {
        return Err(DomainError::NotAuthorized(
            "You can only leave your own team membership.".to_string(),
        ));
    }

    let mut set = HashSet::new();
    set.insert(member.id.to_ascii_lowercase());
    if let Some(pool) = state.store.pg_pool() {
        assert_may_leave_team(&state, pool, &headers, qp, &props, &member).await?;
        enforce_team_minimum_member_invariant(&state, &member.project_id, &set).await?;
        let service = pg_service_for_team_member(&state, pool);
        let tm_table = find_table("TeamMember").ok_or_else(|| {
            DomainError::Internal("TeamMember table missing from schema.".to_string())
        })?;
        let member_uuid = Uuid::parse_str(&member.id)
            .map_err(|_| DomainError::BadData("Invalid team member ID.".to_string()))?;
        service
            .delete_one_by_id(tm_table, member_uuid, false, &InteractionProps::root())
            .await?;
    } else {
        enforce_team_minimum_member_invariant(&state, &member.project_id, &set).await?;
        let deleted = state.store.delete_team_member(&member.id).await?;
        if deleted {
            refresh_permissions_of_leaver(&state, &caller_id, &member.project_id).await;
        }
    }
    Ok(Json(json!({
        "teamMemberId": member.id,
        "left": true,
    })))
}
