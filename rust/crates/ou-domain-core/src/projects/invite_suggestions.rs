//! Whom a project's invitation form suggests: people of the project and, on a self-hosted
//! server, accounts of the server.

use super::*;

const TEAM_NOT_FOUND_FOR_SUGGESTIONS_MESSAGE: &str =
    "This team no longer exists in this project. Reload the page and pick another team.";
const INVITE_SUGGESTIONS_LIMIT: usize = 10;
const INVITE_SUGGESTIONS_SERVER_LIMIT: usize = 5;

fn parse_invite_suggestions_request(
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

/// An account of the server as a suggestion names it: its ID, name and email address.
type ServerAccount = (String, String, String);

/// The server's accounts whose name or email address holds `text`: the first few by name, then
/// the first few by address, so the same account can be in it twice (Node's
/// `InviteSuggestions.findServerAccounts`).
async fn find_server_accounts(
    state: &CoreDomainState,
    text: &str,
) -> Result<Vec<ServerAccount>, DomainError> {
    let Some(pool) = state.store.pg_pool() else {
        let needle = text.to_ascii_lowercase();
        let accounts: Vec<ServerAccount> = state
            .store
            .list_users()
            .await?
            .into_iter()
            .map(|user| (user.id, user.name, user.email))
            .collect();
        let first_by = |field: fn(&ServerAccount) -> &String| {
            let mut found: Vec<ServerAccount> = accounts
                .iter()
                .filter(|account| field(account).to_ascii_lowercase().contains(&needle))
                .cloned()
                .collect();
            found.sort_by(|a, b| field(a).cmp(field(b)));
            found.truncate(INVITE_SUGGESTIONS_SERVER_LIMIT);
            found
        };
        return Ok([
            first_by(|(_, name, _)| name),
            first_by(|(_, _, email)| email),
        ]
        .concat());
    };
    let users = find_table("User")
        .ok_or_else(|| DomainError::Internal("User table missing from schema.".to_string()))?;
    let service = pg_service_for_read(state, pool);
    let select = Map::from_iter(
        ["_id", "name", "email"].map(|column| (column.to_string(), Value::Bool(true))),
    );
    let mut found = Vec::new();
    for column in ["name", "email"] {
        let query = Map::from_iter([(
            column.to_string(),
            json!({ "_type": "Search", "value": text }),
        )]);
        let sort = Map::from_iter([(column.to_string(), json!("ASC"))]);
        let page = service
            .find_by(
                users,
                query,
                Some(&select),
                Some(&sort),
                0,
                INVITE_SUGGESTIONS_SERVER_LIMIT as u32,
                &InteractionProps::root(),
                false,
            )
            .await?;
        found.extend(page.rows.iter().map(|row| {
            (
                extract_row_text(row, "_id"),
                extract_row_text(row, "name"),
                extract_row_text(row, "email"),
            )
        }));
    }
    Ok(found)
}

async fn build_invite_suggestions(
    state: &CoreDomainState,
    props: &ou_db_pg::InteractionProps,
    project_id: &str,
    query: &str,
    team_id: Option<&str>,
) -> Result<Value, DomainError> {
    let text = query.trim();
    if text.chars().count() < 2 {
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
        for (user_id, name, email) in find_server_accounts(state, text).await? {
            if candidates.len() >= INVITE_SUGGESTIONS_LIMIT
                || added_server >= INVITE_SUGGESTIONS_SERVER_LIMIT
            {
                break;
            }
            let uid_lower = user_id.to_ascii_lowercase();
            let email = email.trim().to_ascii_lowercase();
            if email.is_empty()
                || seen_user_ids.contains(&uid_lower)
                || seen_emails.contains(&email)
            {
                continue;
            }
            seen_user_ids.insert(uid_lower);
            seen_emails.insert(email.clone());
            added_server += 1;
            candidates.push((user_id, name.trim().to_string(), email));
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
