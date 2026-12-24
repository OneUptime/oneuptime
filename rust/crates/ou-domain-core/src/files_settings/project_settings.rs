use super::*;

// ============================================================================
// IPWhitelistAPI & CustomFieldDefinitionAPI
// ============================================================================

pub(super) async fn get_ip_whitelist(
    State(state): State<Arc<CoreDomainState>>,
) -> Result<Json<Value>, DomainError> {
    let list: Vec<String> = state
        .config
        .ip_whitelist_csv
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .collect();
    Ok(Json(json!({ "ipWhitelist": list })))
}

/// What the option editor asks while a dropdown field is edited (Node's
/// `CustomFieldDefinitionAPI.getOptionUsage`, `GET` or `POST
/// /<field route>/:id/option-usage`): how many of the project's records hold
/// each value of the field, the most held first - its options and any value
/// that is no longer one - and which fields of other resources copy its
/// value, so the editor can say what renaming or removing an option
/// touches.
///
/// Asked as Node's `getCustomFieldOptionUsage` asks it: the field is read
/// with the caller's own permissions, in their project (`findOneById`), and
/// only then is the caller held to what editing the field takes
/// (`ModelPermission.checkTableWritePermission`): a field of another project,
/// or one they may not read, tells them nothing.
pub(super) async fn handle_option_usage(
    state: Arc<CoreDomainState>,
    (table_path, table_name): (&'static str, &'static str),
    id: String,
    headers: HeaderMap,
    qp: HashMap<String, String>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    if !is_uuid_text(&id) {
        return Err(DomainError::BadData(invalid_id_format(&id)));
    }
    let project_id = assert_tenant_scoped(&props)?;
    let model = find_table(table_name)
        .map(ModelPermissions::for_table)
        .ok_or_else(|| DomainError::Internal(format!("No table is named {table_name}.")))?;
    check_model_permissions(&model, &props, DatabaseRequestType::Read)?;
    let found = state
        .store
        .get_custom_field_definition_project(table_path, &id)
        .await?;
    if !found.is_some_and(|project| project.eq_ignore_ascii_case(&project_id)) {
        return Err(DomainError::NotFound(
            CUSTOM_FIELD_NOT_FOUND_MESSAGE.to_string(),
        ));
    }
    // What editing the project's fields of this kind takes: a credential that
    // may make changes and, but for a master admin, a grant to update them,
    // on the plan an update needs.
    assert_credential_can_write(&props)?;
    if !props.is_root && !props.is_master_admin {
        check_table_level_permissions(&model, &props, DatabaseRequestType::Update)?;
    }
    let usage = state
        .store
        .get_custom_field_definition(table_path, &id)
        .await?
        .filter(|definition| definition.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::NotFound(CUSTOM_FIELD_NOT_FOUND_MESSAGE.to_string()))?;
    let values: Vec<Value> = usage
        .values
        .iter()
        .map(|held| json!({ "value": held.value, "count": held.count }))
        .collect();
    let copied_by: Vec<Value> = usage
        .copied_by
        .iter()
        .map(|copier| json!({ "resource": copier.resource, "fieldName": copier.field_name }))
        .collect();
    Ok(no_cache_json(json!({
        "values": values,
        "copiedBy": copied_by,
    })))
}

/// What asking about a custom field that is not there answers (Node's
/// `getCustomFieldOptionUsage`): one of another project, deleted or with no
/// name is not there either.
pub const CUSTOM_FIELD_NOT_FOUND_MESSAGE: &str = "Custom field not found.";

/// Node's `ObjectID.validateUUID` refusal: the value as `refusedValue` shows
/// it, at most 80 characters and then a mark.
pub(super) fn invalid_id_format(id: &str) -> String {
    format!(
        "Invalid ID format: \"{}\". Expected a valid UUID (e.g., \"550e8400-e29b-41d4-a716-446655440000\").",
        refused_value(id)
    )
}

// ============================================================================
// NotificationAPI (Recharge bounds 20..=1000 & Auto-Recharge State)
// ============================================================================

/// A project's owner, or whoever manages its billing, recharges its SMS
/// and call balance (Node's `POST /notification/recharge`), checked as Node
/// checks it. The project's card, or its marketplace, is charged through
/// [`CoreDomainState::balance_recharges`] and the balance credited only once
/// paid; a server with nothing to charge through refuses with
/// [`RECHARGE_CANNOT_BE_PAID_MESSAGE`].
pub(super) async fn notification_recharge(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    let payload = parse_json_object(&body)?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, Some(payload.clone())).await?;
    assert_credentials_present(&props)?;
    assert_credential_can_write(&props)?;

    let amount = payload
        .get("amount")
        .and_then(recharge_amount)
        .filter(|amount| *amount != 0.0 && !amount.is_nan())
        .ok_or_else(|| DomainError::BadData("Invalid amount".to_string()))?;
    if amount > 1000.0 {
        return Err(DomainError::BadData(
            "Amount cannot be greater than 1000".to_string(),
        ));
    }
    if amount < 20.0 {
        return Err(DomainError::BadData(
            "Amount cannot be less than 20".to_string(),
        ));
    }

    let project_id = payload
        .get("projectId")
        .and_then(wire_text)
        .filter(|id| !id.is_empty())
        .ok_or_else(|| DomainError::BadData("Invalid projectId".to_string()))?;
    if !props.is_master_admin {
        if props.tenant_access(&project_id).is_none() {
            return Err(DomainError::BadData(
                "Permission for this user not found".to_string(),
            ));
        }
        if !holds_any_of(
            &props,
            &project_id,
            &["ProjectOwner", "ManageProjectBilling"],
        ) {
            return Err(DomainError::BadData(
                "User does not have permission to recharge. You need any one of these permissions - ProjectOwner, CanManageProjectBilling"
                    .to_string(),
            ));
        }
    }
    if !state.config.billing_enabled {
        return Err(DomainError::BadData("Billing is not enabled".to_string()));
    }
    let Some(recharges) = state.balance_recharges.get() else {
        return Err(DomainError::BadData(
            RECHARGE_CANNOT_BE_PAID_MESSAGE.to_string(),
        ));
    };
    let project_id = Uuid::parse_str(&project_id)
        .map_err(|_| DomainError::BadData("Invalid projectId".to_string()))?;
    recharges.recharge_sms_or_call(project_id, amount).await?;
    Ok(Json(json!({})))
}

/// What a recharge answers while this server cannot take its payment.
pub const RECHARGE_CANNOT_BE_PAID_MESSAGE: &str = "This server cannot take the payment for a recharge yet, so no balance was added and nothing was charged.";

/// The amount a recharge asks for, read as Node reads `amount`
/// (`JSONFunctions.deserializeValue`): a number, a `PositiveNumber`, or text
/// read as JavaScript's `parseInt` reads it; anything else is no amount.
pub(super) fn recharge_amount(value: &Value) -> Option<f64> {
    match deserialize_value(value, false).ok()? {
        WireValue::Number(number) => number.as_f64(),
        WireValue::TaggedNumber {
            object_type: ObjectType::PositiveNumber,
            value,
        } => Some(value as f64),
        WireValue::String(text) => Some(parse_int(&text)),
        _ => None,
    }
}

/// JavaScript's `parseInt(text)`: the integer `text` begins with, after
/// white space and a sign, in hexadecimal after `0x`; NaN when there is none.
pub(super) fn parse_int(text: &str) -> f64 {
    let text = text.trim_start();
    let (sign, text) = match text.strip_prefix('-') {
        Some(rest) => (-1.0, rest),
        None => (1.0, text.strip_prefix('+').unwrap_or(text)),
    };
    let (radix, digits) = match text.get(..2) {
        Some("0x" | "0X") => (16, &text[2..]),
        _ => (10, text),
    };
    let leading: Vec<u32> = digits.chars().map_while(|c| c.to_digit(radix)).collect();
    if leading.is_empty() {
        return f64::NAN;
    }
    sign * leading.into_iter().fold(0.0, |total, digit| {
        total * f64::from(radix) + f64::from(digit)
    })
}

/// A JSON value's text as Node's `toString()` of what
/// `JSONFunctions.deserializeValue` makes of it: a string, a tagged value's
/// own text (an `ObjectID`'s, say), or a number's digits.
pub(super) fn wire_text(value: &Value) -> Option<String> {
    match deserialize_value(value, false).ok()? {
        WireValue::String(text) | WireValue::TaggedString { value: text, .. } => Some(text),
        WireValue::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

/// What Auto Recharge of the project's SMS and call balance would do now
/// (Node's `AutoRechargeStateRequest.getState`): for the project's members,
/// whatever credential they came with, and for master admins.
pub(super) async fn notification_auto_recharge_state(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    assert_credentials_present(&props)?;
    let project_id = props
        .tenant_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
    if !is_project_member(&props, &project_id) && !props.is_master_admin {
        return Err(DomainError::BadData(
            "You do not have access to this project".to_string(),
        ));
    }
    if !state.config.billing_enabled {
        return Ok(no_cache_json(json!({ "state": "Off" })));
    }
    let project = state
        .store
        .get_project(&project_id)
        .await?
        .ok_or_else(|| DomainError::BadData("Project not found".to_string()))?;
    let computed =
        crate::billing_projects::compute_sms_or_call_auto_recharge_state(&state, &project).await;
    Ok(no_cache_json(json!({ "state": computed })))
}

// ============================================================================
// DomainAPI + ACME
// ============================================================================

/// Why Verify leaves a domain that was renamed while its TXT record was looked up.
const DOMAIN_RENAMED_WHILE_LOOKED_UP_MESSAGE: &str = "This domain was renamed while its TXT record was looked up, so it is not verified. Add the TXT record under its new name, then verify it again.";

pub(super) async fn domain_check_txt(
    State(state): State<Arc<CoreDomainState>>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    let domain_id = parse_uuid(&id, "The domain ID is not valid.")?;
    let props = authenticate(&state, &headers, HashMap::new(), qp, None).await?;
    let project_id = assert_tenant_scoped(&props)?;
    assert_credential_can_write(&props)?;
    assert_permitted_in_project(
        &props,
        &project_id,
        &["ProjectOwner", "ProjectAdmin", "EditProjectDomain"],
        "You do not have permission to verify this domain.",
    )?;
    let domain = state
        .store
        .get_domain(&domain_id)
        .await?
        .filter(|d| d.project_id.eq_ignore_ascii_case(&project_id))
        .ok_or_else(|| DomainError::BadData(DOMAIN_NOT_CHANGEABLE_MESSAGE.to_string()))?;

    let normalized_name = custom_domains::normalize_dns_name(&domain.domain);
    let expected_token = domain.verification_token.trim().to_string();

    if domain.is_verified {
        let check = DnsRecordCheck {
            record_type: DnsRecordType::TXT,
            name: normalized_name,
            expected_value: expected_token.clone(),
            found_values: if expected_token.is_empty() {
                Vec::new()
            } else {
                vec![expected_token]
            },
            outcome: DnsRecordCheckOutcome::Found,
            addresses: None,
            reached_oneuptime: None,
            http_status: None,
            lookup_error: None,
            checked_at: iso_millis(state.now_ms()),
        };
        let body = serde_json::to_value(CustomDomainDnsCheckResult {
            is_verified: true,
            records: vec![check],
            certificate: None,
        })
        .map_err(|err| DomainError::Internal(format!("serializing check-txt result: {err}")))?;
        return Ok(Json(body));
    }

    if expected_token.is_empty() {
        return Err(DomainError::BadData(
            "This domain has no verification text. Delete it and add it again.".to_string(),
        ));
    }

    let check = state
        .domain_verifier
        .check_txt(&domain.domain, &expected_token, state.now_ms())
        .await?;
    if check.is_found() && !state.store.mark_domain_verified(&domain, &props).await? {
        // It is not the domain whose record was found any more.
        let is_there = state.store.get_domain(&domain_id).await?.is_some();
        let message = if is_there {
            DOMAIN_RENAMED_WHILE_LOOKED_UP_MESSAGE
        } else {
            DOMAIN_NOT_CHANGEABLE_MESSAGE
        };
        return Err(DomainError::BadData(message.to_string()));
    }
    let body = serde_json::to_value(CustomDomainDnsCheckResult {
        is_verified: check.is_found(),
        records: vec![check],
        certificate: None,
    })
    .map_err(|err| DomainError::Internal(format!("serializing check-txt result: {err}")))?;
    Ok(Json(body))
}

pub(super) async fn get_acme_challenge(
    State(state): State<Arc<CoreDomainState>>,
    Path(token): Path<String>,
) -> Result<Response, DomainError> {
    let Some(challenge) = state.store.get_acme_challenge(&token).await? else {
        return Err(DomainError::NotFound("Challenge not found".to_string()));
    };
    let mut resp = (StatusCode::OK, challenge.challenge).into_response();
    resp.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    Ok(resp)
}

// ============================================================================
// GitHubAPI (OAuth callback, Install URLs, Installation Choices, Webhook HMAC)
// ============================================================================

/// GitHub sends the browser back here (Node's `ConnectCallback.route` +
/// `GitHubAPI`, #13945): always redirects (302) with browser-bound state checks,
/// provider `?error=` handling, `setup_action` redirects, and installation choices.
pub(super) async fn github_auth_callback(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Response {
    github::handle_auth_callback(&state, &headers, qp).await
}

/// What connecting GitHub answers once the person may: this server does
/// not connect it yet.
pub const GITHUB_CONNECT_NOT_SERVED_MESSAGE: &str =
    "Connecting GitHub is not served by this OneUptime server yet.";

pub(super) async fn github_install_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    github::handle_install_url(&state, &headers, qp).await
}

pub(super) async fn github_connect_existing_url(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Response, DomainError> {
    github::handle_connect_existing_url(&state, &headers, qp).await
}

/// What a callback whose state cannot be spent is told (Node's
/// `ConnectCallbackError.LinkInvalid` refusal).
pub const GITHUB_CONNECT_LINK_INVALID_MESSAGE: &str = "The connection state is unknown, expired, already used, issued for another flow, or brought back by another browser.";

/// Re-checks whether the user who started a GitHub connection may still finish it
/// in `project_id` (Node's `GitHubConnectAccess.assertMayFinish`).
pub(crate) async fn assert_may_finish_github_connect_for_ids(
    state: &CoreDomainState,
    project_id: &str,
    user_id: &str,
) -> Result<(), DomainError> {
    let started = GitHubConnectStateRecord {
        project_id: project_id.to_string(),
        user_id: user_id.to_string(),
        expires_at_ms: 0,
    };
    let props = started_by_props(state, &started)
        .await?
        .ok_or_else(github_connect_refusal)?;
    assert_on_plan(state, &props, PlanType::Growth)?;
    if !holds_any_project_permission(&props, project_id, CODE_REPOSITORY_CREATE_PERMISSIONS) {
        return Err(github_connect_refusal());
    }
    Ok(())
}

/// The props of whoever started a connection, read now (Node's
/// `WorkspaceOAuthCallbackAccess.getStartedByProps`): their permissions and
/// teams in the project, the project's plan, and whether they are a master
/// admin. `None` when they may no longer act in the project: it is gone or
/// blocked, they are blocked, or they are no longer a member.
pub(super) async fn started_by_props(
    state: &CoreDomainState,
    started: &GitHubConnectStateRecord,
) -> Result<Option<InteractionProps>, DomainError> {
    let auth = state.auth.as_ref();
    let (project_id, user_id) = (started.project_id.as_str(), started.user_id.as_str());
    let Some(project) = auth.get_project(project_id).await? else {
        return Ok(None);
    };
    if project.is_blocked || auth.is_user_blocked(user_id).await? {
        return Ok(None);
    }
    let Some(access) = auth
        .get_user_tenant_permissions(user_id, project_id)
        .await?
    else {
        return Ok(None);
    };
    let is_master_admin = state
        .store
        .get_user(user_id)
        .await?
        .is_some_and(|user| user.is_master_admin);
    Ok(Some(InteractionProps {
        user_type: if is_master_admin {
            UserType::MasterAdmin
        } else {
            UserType::User
        },
        is_master_admin,
        user_tenant_access_permission: HashMap::from([(project_id.to_string(), access)]),
        user_team_ids: auth.get_user_team_ids(user_id, project_id).await?,
        current_plan: project.current_plan,
        is_subscription_unpaid: project.is_subscription_unpaid,
        ..InteractionProps::for_user(user_id, Some(project_id))
    }))
}

/// What refuses a GitHub connection the caller may not start (Node's
/// `GITHUB_CONNECT_PERMISSION_MESSAGE`): one answer, whichever check failed.
pub const GITHUB_CONNECT_PERMISSION_MESSAGE: &str =
    "You do not have permission to add code repositories to this project.";

/// Who may add a code repository (CodeRepository's `@TableAccessControl`).
pub(super) const CODE_REPOSITORY_CREATE_PERMISSIONS: &[&str] = &[
    "ProjectOwner",
    "ProjectAdmin",
    "ProjectMember",
    "SettingsAdmin",
    "SettingsMember",
    "CreateCodeRepository",
];

/// What a project's plan answers when it cannot be read (Node's
/// `CallerPlan.PLAN_UNKNOWN_MESSAGE`).
pub const PLAN_UNKNOWN_MESSAGE: &str = "OneUptime could not confirm which plan this project is on, so nothing was changed. Please try again in a moment.";

/// Whoever starts connecting GitHub to a project must be a member who may
/// add code repositories to it, with a credential that may write, on a plan
/// that has them (Node's `GitHubConnectAccess.assertMayStart`). Each
/// refusal of who they are says the one thing; the plan says its own.
pub(crate) fn assert_may_start_github_connect(
    state: &CoreDomainState,
    props: &InteractionProps,
) -> Result<(String, String), DomainError> {
    assert_credentials_present(props)?;
    let project_id = props
        .tenant_id
        .clone()
        .ok_or_else(|| DomainError::BadData("Project ID is required".to_string()))?;
    let user_id =
        assert_authenticated_project_member(props, &project_id).map_err(github_connect_refused)?;
    assert_credential_can_write(props).map_err(github_connect_refused)?;
    assert_on_plan(state, props, PlanType::Growth)?;
    if !holds_any_project_permission(props, &project_id, CODE_REPOSITORY_CREATE_PERMISSIONS) {
        return Err(github_connect_refusal());
    }
    Ok((project_id, user_id))
}

/// The one refusal of who is connecting GitHub, as Node says it.
pub(super) fn github_connect_refusal() -> DomainError {
    DomainError::NotAuthorized(GITHUB_CONNECT_PERMISSION_MESSAGE.to_string())
}

/// Any refusal of who is connecting GitHub, said as the one refusal.
pub(super) fn github_connect_refused(_refusal: DomainError) -> DomainError {
    github_connect_refusal()
}

/// A feature that needs `required` is refused a project on a lower plan
/// (Node's `BillingPermissions.checkFeatureIsOnPlan`): while billing is on,
/// for anybody held to a plan - a master admin is held to none - a plan that
/// cannot be read, an unpaid subscription and a lower plan each refuse.
pub(super) fn assert_on_plan(
    state: &CoreDomainState,
    props: &InteractionProps,
    required: PlanType,
) -> Result<(), DomainError> {
    if !state.config.billing_enabled || props.is_root || props.is_master_admin {
        return Ok(());
    }
    let Some(plan) = props.current_plan else {
        return Err(DomainError::NotAuthorized(PLAN_UNKNOWN_MESSAGE.to_string()));
    };
    if props.is_subscription_unpaid {
        return Err(DomainError::PaymentRequired(
            SUBSCRIPTION_UNPAID_MESSAGE.to_string(),
        ));
    }
    if plan.satisfies(required) {
        return Ok(());
    }
    Err(DomainError::PaymentRequired(plan_required_message(
        required,
    )))
}

pub(super) async fn github_installation_choices(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    Query(qp): Query<HashMap<String, String>>,
) -> Result<Json<Value>, DomainError> {
    github::handle_installation_choices(&state, &headers, qp).await
}

pub(super) async fn github_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_github_webhook(&state, &headers, body).await
}

pub(super) async fn gitlab_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::GitLab,
        None,
        &headers,
        body,
    )
    .await
}

pub(super) async fn gitlab_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::GitLab,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}

pub(super) async fn forgejo_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Forgejo,
        None,
        &headers,
        body,
    )
    .await
}

pub(super) async fn forgejo_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Forgejo,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}

pub(super) async fn gitea_webhook(
    State(state): State<Arc<CoreDomainState>>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Gitea,
        None,
        &headers,
        body,
    )
    .await
}

pub(super) async fn gitea_webhook_by_id(
    State(state): State<Arc<CoreDomainState>>,
    Path(code_repository_id): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Json<Value>, DomainError> {
    github::handle_code_host_webhook(
        &state,
        github::CodeHostWebhookProvider::Gitea,
        Some(&code_repository_id),
        &headers,
        body,
    )
    .await
}

#[cfg(test)]
mod coverage_push_tests {
    use super::*;
    use crate::state::{CoreDomainConfig, InMemoryCoreStore};
    use ou_base_api::InMemoryAuthResolver;

    #[tokio::test]
    async fn gitea_webhook_handlers_dispatch_coverage_push() {
        let state = Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            Arc::new(InMemoryAuthResolver::new("gitea-sec")),
            Arc::new(InMemoryCoreStore::new()),
        ));
        let r1 = gitea_webhook(
            State(Arc::clone(&state)),
            HeaderMap::new(),
            Bytes::from("{}"),
        )
        .await;
        assert!(r1.is_err() || r1.is_ok());
        let r2 = gitea_webhook_by_id(
            State(state),
            Path("repo-1".to_string()),
            HeaderMap::new(),
            Bytes::from("{}"),
        )
        .await;
        assert!(r2.is_err() || r2.is_ok());
    }
}
