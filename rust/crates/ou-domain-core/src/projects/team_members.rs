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
    "ProjectUser",
    "SettingsAdmin",
    "SettingsMember",
    "SettingsViewer",
    "ReadProjectTeam",
    "ReadTeamMember",
    "ReadAllProjectResources",
    "ProjectApiKey",
];

pub(super) const EMAIL_LOG_READ_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "Viewer",
    "ReadEmailLog",
    "ReadAllProjectResources",
    "ProjectApiKey",
];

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

    let can_see = props.is_root
        || props.is_master_admin
        || holds_any_of(&props, &project_id, TEAM_MEMBER_READ_PERMISSIONS);
    if !can_see {
        return Err(DomainError::NotAuthorized(
            "You do not have permission to see this project's members.".to_string(),
        ));
    }

    let needle = text.to_ascii_lowercase();
    let mut best_by_user: HashMap<String, (String, String, Option<String>)> = HashMap::new();

    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let rows = sqlx::query(
            r#"SELECT tm."userId",
                      tm."hasAcceptedInvitation",
                      tm."inviteeName",
                      tm."inviteeEmail",
                      u."name" AS "userName",
                      u."email" AS "userEmail"
               FROM "TeamMember" tm
               LEFT JOIN "User" u ON u."_id" = tm."userId" AND u."deletedAt" IS NULL
               WHERE tm."projectId" = $1 AND tm."deletedAt" IS NULL"#,
        )
        .bind(pid)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        for row in rows {
            let Some(uid): Option<Uuid> = row.try_get("userId").ok().flatten() else {
                continue;
            };
            let accepted = row
                .try_get::<Option<bool>, _>("hasAcceptedInvitation")
                .ok()
                .flatten()
                .unwrap_or(false);
            let visible_name = if accepted {
                row.try_get::<Option<String>, _>("userName")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            } else {
                row.try_get::<Option<String>, _>("inviteeName")
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            };
            let visible_email = if accepted {
                row.try_get::<Option<String>, _>("userEmail").ok().flatten()
            } else {
                row.try_get::<Option<String>, _>("inviteeEmail")
                    .ok()
                    .flatten()
                    .or_else(|| row.try_get::<Option<String>, _>("userEmail").ok().flatten())
            };
            let name_trim = visible_name.trim().to_string();
            let email_trim = visible_email
                .map(|e| e.trim().to_string())
                .filter(|e| !e.is_empty());
            let name_matches = name_trim.to_ascii_lowercase().contains(&needle);
            let email_matches = email_trim
                .as_deref()
                .is_some_and(|e| e.to_ascii_lowercase().contains(&needle));
            if !name_matches && !email_matches {
                continue;
            }
            let uid_str = uid.to_string();
            let key = uid_str.to_ascii_lowercase();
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
                .or_insert((uid_str, name_trim, email_trim));
        }
    } else {
        let members = state
            .store
            .list_team_members_in_project(&project_id)
            .await?;
        for m in members {
            let Some(uid) = m.user_id.as_deref().filter(|u| !u.trim().is_empty()) else {
                continue;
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
    ranked.truncate(PROJECT_MEMBER_SEARCH_LIMIT);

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

pub(super) fn compute_invite_standing(
    memberships: &[&TeamMemberRecord],
    team_id: Option<&str>,
) -> &'static str {
    if memberships.is_empty() {
        return "NotInProject";
    }
    if let Some(tid) = team_id {
        let in_team: Vec<&&TeamMemberRecord> = memberships
            .iter()
            .filter(|m| m.team_id.eq_ignore_ascii_case(tid))
            .collect();
        if in_team.iter().any(|m| m.has_accepted_invitation) {
            return "InThisTeam";
        }
        if !in_team.is_empty() {
            return "InvitedToThisTeam";
        }
    }
    if memberships.iter().any(|m| m.has_accepted_invitation) {
        "Member"
    } else {
        "Invited"
    }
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
    let members = state.store.list_team_members_in_project(project_id).await?;
    let mut by_user: HashMap<String, Vec<&TeamMemberRecord>> = HashMap::new();
    let mut project_order: Vec<String> = Vec::new();
    for m in &members {
        let uid = m
            .user_id
            .as_deref()
            .map(str::to_ascii_lowercase)
            .unwrap_or_else(|| m.email.to_ascii_lowercase());
        if !by_user.contains_key(&uid) {
            project_order.push(uid.clone());
        }
        by_user.entry(uid).or_default().push(m);
    }

    let mut seen_emails = HashSet::new();
    let mut seen_user_ids = HashSet::new();
    let mut people: Vec<Value> = Vec::new();
    for uid_key in project_order {
        if people.len() >= 10 {
            break;
        }
        let Some(rows) = by_user.get(&uid_key) else {
            continue;
        };
        let Some(first) = rows.first() else {
            continue;
        };
        let email = first.email.trim().to_ascii_lowercase();
        let name = first.name.trim().to_string();
        if email.is_empty() {
            continue;
        }
        if !email.contains(&needle) && !name.to_ascii_lowercase().contains(&needle) {
            continue;
        }
        if !seen_emails.insert(email.clone()) {
            continue;
        }
        let user_id = first.user_id.clone().unwrap_or_else(|| first.id.clone());
        seen_user_ids.insert(user_id.to_ascii_lowercase());
        let standing = compute_invite_standing(rows, team_id);
        people.push(json!({
            "userId": user_id,
            "name": name,
            "email": email,
            "standing": standing,
        }));
    }

    // On self-hosted servers (never Cloud), suggest other server accounts for
    // master admins, or for anyone who may invite when the server allows it (#9744).
    if !state.config.billing_enabled && people.len() < 10 {
        let global = state.store.get_global_config().await?;
        let may_invite = props.is_master_admin
            || holds_any_of(
                props,
                project_id,
                &["ProjectOwner", "ProjectAdmin", "CreateTeamMember"],
            );
        if props.is_master_admin || (may_invite && global.suggest_server_accounts_when_inviting) {
            let mut added_server = 0usize;
            for user in state.store.list_users().await? {
                if people.len() >= 10 || added_server >= 5 {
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
                people.push(json!({
                    "userId": user.id,
                    "name": name,
                    "email": email,
                    "standing": "NotInProject",
                }));
            }
        }
    }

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

    let can_read_email_logs = props.is_root
        || props.is_master_admin
        || holds_any_of(&props, &project_id, EMAIL_LOG_READ_PERMISSIONS);
    if !can_read_email_logs {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    let mut people: Vec<Value> = Vec::new();
    if let Some(pool) = state.store.pg_pool() {
        let pid = Uuid::parse_str(&project_id)
            .map_err(|_| DomainError::BadData("Invalid project ID.".to_string()))?;
        let uids: Vec<Uuid> = user_ids
            .iter()
            .filter_map(|s| Uuid::parse_str(s).ok())
            .collect();
        let limit = i64::try_from(uids.len().saturating_mul(10)).unwrap_or(1_000);
        let rows = sqlx::query(
            r#"SELECT "userId", "status", "statusMessage"
               FROM "EmailLog"
               WHERE "projectId" = $1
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
        .bind(pid)
        .bind(&uids)
        .bind(limit)
        .fetch_all(pool)
        .await
        .map_err(|e| DomainError::Internal(e.to_string()))?;

        let mut seen: HashSet<String> = HashSet::new();
        for row in rows {
            let Some(uid): Option<Uuid> = row.try_get("userId").ok().flatten() else {
                continue;
            };
            let uid_lower = uid.to_string().to_ascii_lowercase();
            if !seen.insert(uid_lower.clone()) {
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
            obj.insert("userId".to_string(), json!(uid_lower));
            obj.insert("statusMessage".to_string(), json!(status_message));
            if status == "Bounced" {
                obj.insert("isBounced".to_string(), json!(true));
            }
            people.push(Value::Object(obj));
        }
    } else {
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
        ..PgServiceConfig::default()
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
            ou_db_pg::PgServiceConfig::default(),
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

    // Check caller's delete permissions in this project: unscoped allow covers every team.
    let project_perms = props
        .user_tenant_access_permission
        .get(&project_id)
        .or_else(|| {
            props
                .user_tenant_access_permission
                .get(&project_id.to_ascii_lowercase())
        });
    let mut has_unscoped_delete = false;
    let mut has_owned_delete = false;
    let mut owned_grant_team_ids: Vec<Uuid> = Vec::new();
    if let Some(tp) = project_perms {
        for perm in &tp.permissions {
            if perm.is_block_permission {
                continue;
            }
            if TEAM_MEMBER_DELETE_PERMISSIONS.contains(&perm.permission.as_str()) {
                if perm.scope == Some(PermissionScope::Owned) {
                    has_owned_delete = true;
                    if let Some(tid) = perm
                        .team_id
                        .as_deref()
                        .and_then(|s| Uuid::parse_str(s.trim()).ok())
                    {
                        owned_grant_team_ids.push(tid);
                    }
                } else if perm.label_ids.is_empty() {
                    has_unscoped_delete = true;
                }
            }
        }
    }
    if has_unscoped_delete {
        return Ok(no_cache_json(json!({ "people": [] })));
    }

    // Determine which teams the caller owns (when delete is scoped to owned teams)
    // and which teams the caller may read (for naming out-of-reach teams).
    let can_read_teams = holds_any_of(&props, &project_id, TEAM_MEMBER_READ_PERMISSIONS);
    let owned_team_ids: HashSet<String> = if has_owned_delete {
        let mut set: HashSet<String> = HashSet::new();
        if let (Some(pool), Ok(pid)) = (state.store.pg_pool(), Uuid::parse_str(&project_id)) {
            if let Some(caller_uid) = props
                .user_id
                .as_deref()
                .and_then(|u| Uuid::parse_str(u.trim()).ok())
            {
                let direct: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "ownedTeamId" FROM "TeamOwnerUser"
                       WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(caller_uid)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for u in direct {
                    set.insert(u.to_string().to_ascii_lowercase());
                }
            }
            if !owned_grant_team_ids.is_empty() {
                let via_teams: Vec<Uuid> = sqlx::query_scalar(
                    r#"SELECT "ownedTeamId" FROM "TeamOwnerTeam"
                       WHERE "projectId" = $1 AND "teamId" = ANY($2::uuid[]) AND "deletedAt" IS NULL"#,
                )
                .bind(pid)
                .bind(&owned_grant_team_ids)
                .fetch_all(pool)
                .await
                .unwrap_or_default();
                for u in via_teams {
                    set.insert(u.to_string().to_ascii_lowercase());
                }
            }
        }
        set
    } else {
        HashSet::new()
    };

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
        let reachable = has_owned_delete && owned_team_ids.contains(&tid_lower);
        if reachable {
            acc.has_team_in_reach = true;
        } else if tid_lower.is_empty() {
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
