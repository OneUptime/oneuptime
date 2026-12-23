//! Numbered-list order hooks, IncidentCustomFieldHooks, WorkspaceNotificationRuleHooks, and CustomDomainHooks.

use super::*;

// ============================================================================
// Numbered-list append order hooks + OnCallDutyPolicyScheduleLayer defaults
// ============================================================================

pub(super) async fn next_append_order(
    ctx: HookContext<'_>,
    scope_query: Map<String, Value>,
) -> Result<i64, DbError> {
    let mut query = scope_query;
    query.insert("order".to_string(), json!({ "_type": "NotNull" }));
    let mut select = Map::new();
    select.insert("order".to_string(), Value::Bool(true));
    let mut sort = Map::new();
    sort.insert("order".to_string(), Value::String("DESC".to_string()));
    let found = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            Some(&sort),
            0,
            1,
            &root_props(),
            false,
        )
        .await?;
    let max_order = found
        .rows
        .first()
        .and_then(|row| row.get("order"))
        .and_then(|v| v.as_i64().or_else(|| v.as_f64().map(|f| f as i64)))
        .unwrap_or(0);
    Ok(max_order.saturating_add(1).max(1))
}

pub(super) fn order_is_unset(data: &PgRow) -> bool {
    match data.get("order") {
        None | Some(Value::Null) => true,
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v <= 0),
        Some(v) => js::is_falsy(Some(v)),
    }
}

/// Generic append-order hook for numbered list tables whose `"order"` column is
/// NOT NULL in Postgres (`StatusPageGroup`, `StatusPageResource`).
#[derive(Debug, Clone, Copy)]
pub struct NumberedListAppendHooks {
    pub(super) scope_columns: &'static [&'static str],
}

impl NumberedListAppendHooks {
    /// Creates an append-order hook scoped by `scope_columns`.
    pub const fn new(scope_columns: &'static [&'static str]) -> Self {
        Self { scope_columns }
    }
}

#[async_trait]
impl ModelHooks for NumberedListAppendHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            for &col in self.scope_columns {
                if let Some(id) = create_by
                    .data
                    .get(col)
                    .and_then(ou_db_pg::relation_id::read)
                {
                    scope.insert(col.to_string(), Value::String(id));
                }
            }
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }
        Ok(OnCreate::new(create_by))
    }
}

// ============================================================================
// IncidentCustomFieldHooks
// ============================================================================

/// Converts a custom field's display name into its base template `variableKey`
/// matching `CustomFieldVariableKey.makeKeyFromName` (`snake_case`, ASCII
/// lowercase alphanumeric runs joined by single `_`, max 64 chars, fallback `"field"`).
pub fn make_custom_field_variable_key(name: &str) -> String {
    let mut out = String::new();
    let mut prev_sep = true;
    for ch in name.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_sep = false;
        } else if !prev_sep {
            out.push('_');
            prev_sep = true;
        }
    }
    let trimmed = out.trim_matches('_');
    let truncated = if trimmed.len() > CUSTOM_FIELD_KEY_MAX_LEN {
        trimmed[..CUSTOM_FIELD_KEY_MAX_LEN].trim_end_matches('_')
    } else {
        trimmed
    };
    if truncated.is_empty() {
        "field".to_string()
    } else {
        truncated.to_string()
    }
}

/// Deduplicates `base` against `existing` using `_2`, `_3`, ... suffixes within
/// `CUSTOM_FIELD_KEY_MAX_LEN` (`makeUniqueKey`).
pub fn make_unique_variable_key(base: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(base) {
        return base.to_string();
    }
    let mut suffix: usize = 2;
    loop {
        let suffix_str = format!("_{suffix}");
        let max_base = CUSTOM_FIELD_KEY_MAX_LEN.saturating_sub(suffix_str.len());
        let stem = if base.len() > max_base {
            base[..max_base].trim_end_matches('_')
        } else {
            base
        };
        let stem = if stem.is_empty() { "field" } else { stem };
        let candidate = format!("{stem}{suffix_str}");
        if !existing.contains(&candidate) {
            return candidate;
        }
        suffix += 1;
    }
}

/// Why several custom fields cannot be renamed by one update (`IncidentCustomFieldService`).
pub const CUSTOM_FIELDS_RENAMED_TOGETHER_REFUSAL: &str = "Incident custom fields can only be renamed one at a time. Update a single field to change its name.";
/// Why a custom field cannot take the name another one has.
pub const CUSTOM_FIELD_NAME_TAKEN_REFUSAL: &str =
    "Another incident custom field already has this name. Choose a different name.";

/// `IncidentCustomFieldService.prepareRename`'s refusals: an update that renames a field - to
/// any name but its own - touches that field alone, and never gives it the name another field
/// of its project has, whatever the case. Only the fields the caller may write are read, and the
/// update is held to them.
pub(super) async fn refuse_custom_field_rename(
    ctx: &HookContext<'_>,
    update_by: &mut UpdateBy,
) -> Result<(), DbError> {
    let Some(new_name) = update_by
        .data
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Ok(());
    };
    let select = Map::from_iter(
        ["_id", "name", "projectId"].map(|column| (column.to_string(), Value::Bool(true))),
    );
    let fields = ctx
        .service
        .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
        .await?;
    let renamed: Vec<&PgRow> = fields
        .iter()
        .filter(|field| {
            field.get("_id").and_then(relation_id::read).is_some()
                && field.get("projectId").and_then(relation_id::read).is_some()
                && field.get("name").and_then(Value::as_str) != Some(new_name.as_str())
        })
        .collect();
    let Some(field) = renamed.first() else {
        return Ok(());
    };
    if fields.len() > 1 {
        return Err(DbError::BadData(
            CUSTOM_FIELDS_RENAMED_TOGETHER_REFUSAL.to_string(),
        ));
    }
    let (Some(field_id), Some(project_id)) = (
        field.get("_id").and_then(relation_id::read),
        field.get("projectId").and_then(relation_id::read),
    ) else {
        return Ok(());
    };
    let query = Map::from_iter([
        ("projectId".to_string(), json!(project_id)),
        ("name".to_string(), same_text(&new_name)),
        (
            "_id".to_string(),
            json!({ "_type": "NotEqual", "value": field_id }),
        ),
    ]);
    let select = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let clashes = ctx
        .service
        .find_by(
            ctx.table,
            query,
            Some(&select),
            None,
            0,
            1,
            &InteractionProps::root(),
            false,
        )
        .await?;
    let Some(clash) = clashes.rows.first() else {
        return Ok(());
    };
    // The field that has the name, where the caller may read it (`NameTakenBy.find`).
    let holder = clash.get("_id").and_then(relation_id::read);
    let taken_by = ctx
        .service
        .taken_by(ctx.table, holder.as_deref(), false, &update_by.props)
        .await;
    Err(DbError::NameTaken {
        message: CUSTOM_FIELD_NAME_TAKEN_REFUSAL.to_string(),
        key_columns: vec!["projectId".to_string(), "name".to_string()],
        constraint: None,
        taken_by: Some(Box::new(taken_by)),
    })
}

/// `IncidentCustomField` hooks (`IncidentCustomFieldService`): generates a unique
/// `variableKey` on create and keeps it immutable on update; a rename touches one field, onto a
/// name no other field of the project has.
#[derive(Debug, Clone, Copy, Default)]
pub struct IncidentCustomFieldHooks;

#[async_trait]
impl ModelHooks for IncidentCustomFieldHooks {
    /// A field's name is held unique here, in its own words (`getUniqueColumnsCheckedOnUpdate`):
    /// a field saved with the name it has is never refused.
    fn unique_columns_checked_on_update(&self) -> Vec<&'static str> {
        vec!["name"]
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let name = extract_str(create_by.data.get("name")).unwrap_or_default();
        let base = make_custom_field_variable_key(&name);

        let mut existing: HashSet<String> = HashSet::new();
        if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(pid));
            let mut select = Map::new();
            select.insert("variableKey".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    q,
                    Some(&select),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &root_props(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                if let Some(k) = row.get("variableKey").and_then(Value::as_str) {
                    if !k.is_empty() {
                        existing.insert(k.to_string());
                    }
                }
            }
        }

        let key = make_unique_variable_key(&base, &existing);
        create_by
            .data
            .insert("variableKey".to_string(), Value::String(key));
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Template variable keys never change after create; drop silently so
        // full-record saves do not fail (matching `IncidentCustomFieldService`).
        update_by.data.remove("variableKey");
        refuse_custom_field_rename(&ctx, &mut update_by).await?;
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// WorkspaceNotificationRuleHooks
// ============================================================================

/// Default updates posted for new On-Call Duty Policy workspace notification rules
/// (`NotificationRuleUpdates.withNewRuleUpdates`, #7971).
pub(super) const DEFAULT_ON_CALL_UPDATES_TO_POST: [&str; 2] = ["OnCallNow", "NobodyOnCall"];

/// `WorkspaceNotificationRule` hooks (`WorkspaceNotificationRuleService`):
/// - On create: defaults `notificationRule.updatesToPost` to
///   `["OnCallNow", "NobodyOnCall"]` for `"On-Call Duty Policy"` rules when the
///   key is absent (preserving explicit `null` and explicit lists).
/// - On update: preserves a single rule's stored `notificationRule.updatesToPost`
///   when the updated `notificationRule` omits that key.
/// - A rule whose `notificationRule` is written again forgets what its channel
///   refused (`onUpdateSuccess`, #12939): `brokenSince` and `brokenReason` are
///   cleared, so the next post says how the channels it names now do.
#[derive(Debug, Clone, Copy, Default)]
pub struct WorkspaceNotificationRuleHooks;

/// Why setting up a rule that posts security data takes a Security role
/// (`SECURITY_RULE_PERMISSION_MESSAGES`): a Security Case rule posts security cases, a Security
/// Hunt rule what hunts find, to the channels it names. `None` for every other kind of rule.
pub(super) fn security_rule_refusal(event_type: &str) -> Option<&'static str> {
    match event_type {
        "Security Case" => Some(
            "A Security Case rule posts security cases to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.",
        ),
        "Security Hunt" => Some(
            "A Security Hunt rule posts what hunts find to Slack and Microsoft Teams, so it takes a role that may set up security playbooks, such as Project Owner, Project Admin or Security Admin.",
        ),
        _ => None,
    }
}

/// The first rule of `rows` that posts security data, by its kind (`findSecurityRuleEventType`).
pub(super) fn first_security_rule_type(rows: &[PgRow]) -> Option<String> {
    rows.iter()
        .filter_map(|row| extract_str(row.get("eventType")))
        .find(|event_type| security_rule_refusal(event_type).is_some())
}

/// `WorkspaceNotificationRuleService.assertMaySetUpSecurityRules`: a rule that posts security
/// data is set up only by a role that may create a security playbook in the project, refused
/// with why; OneUptime itself and a server admin may.
pub(super) fn assert_may_set_up_security_rules(
    props: &InteractionProps,
    event_type: &str,
) -> Result<(), DbError> {
    let Some(refusal) = security_rule_refusal(event_type) else {
        return Ok(());
    };
    if props.is_root || props.is_master_admin {
        return Ok(());
    }
    let playbook_creators =
        find_table("SecurityPlaybook").map_or(&[][..], |table| table.create_permissions());
    let may_set_up = props
        .normalized_tenant_id()
        .is_some_and(|project| holds_any_of(props, &project, playbook_creators));
    if may_set_up {
        Ok(())
    } else {
        Err(DbError::NotAuthorized(refusal.to_string()))
    }
}

/// Refusal when a multi-row `WorkspaceNotificationRule` update omits `updatesToPost` across
/// on-call policy rules that post different updates (`WorkspaceNotificationRuleService.ts`).
pub const WORKSPACE_RULE_UPDATES_DISAGREE_MESSAGE: &str = "This edit writes one notificationRule to on-call policy rules that post different updates, and leaves updatesToPost out. Send updatesToPost with it (null for every update), or edit the rules one at a time.";

fn resolve_kept_updates_for_row(
    row: &PgRow,
    sent_event_type: Option<&str>,
) -> (Option<Value>, String) {
    let stored_event_type = extract_str(row.get("eventType"));
    let effective_event_type = sent_event_type.or(stored_event_type.as_deref());
    if effective_event_type != Some("On-Call Duty Policy") {
        return (None, "every update".to_string());
    }
    let kept = if stored_event_type.as_deref() != effective_event_type {
        Some(json!(DEFAULT_ON_CALL_UPDATES_TO_POST))
    } else {
        row.get("notificationRule")
            .and_then(Value::as_object)
            .and_then(|obj| obj.get("updatesToPost"))
            .cloned()
    };
    let sig = match &kept {
        Some(Value::Array(items)) => {
            let mut sorted: Vec<String> = items
                .iter()
                .map(|v| {
                    v.as_str()
                        .map(ToString::to_string)
                        .unwrap_or_else(|| v.to_string())
                })
                .collect();
            sorted.sort();
            serde_json::to_string(&sorted).unwrap_or_else(|_| "[]".to_string())
        }
        _ => "every update".to_string(),
    };
    (kept, sig)
}

#[async_trait]
impl ModelHooks for WorkspaceNotificationRuleHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(event_type) = extract_str(create_by.data.get("eventType")) {
            assert_may_set_up_security_rules(&create_by.props, &event_type)?;
        }
        let is_on_call_rule =
            extract_str(create_by.data.get("eventType")).as_deref() == Some("On-Call Duty Policy");
        if is_on_call_rule {
            if let Some(Value::Object(rule_obj)) = create_by.data.get_mut("notificationRule") {
                if !rule_obj.contains_key("updatesToPost") {
                    rule_obj.insert(
                        "updatesToPost".to_string(),
                        json!(DEFAULT_ON_CALL_UPDATES_TO_POST),
                    );
                }
            }
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let sent_event_type = extract_str(update_by.data.get("eventType"));
        let omits_updates_to_post = update_by
            .data
            .get("notificationRule")
            .and_then(Value::as_object)
            .is_some_and(|rule| !rule.contains_key("updatesToPost"))
            && sent_event_type
                .as_deref()
                .is_none_or(|et| et == "On-Call Duty Policy");
        // A rule that posts security data, as sent or as stored, is changed only by those who
        // may set one up (`assertMaySetUpSecurityRules`).
        let sent_security_type = sent_event_type
            .clone()
            .filter(|event_type| security_rule_refusal(event_type).is_some());
        let reads_stored_type = !update_by.props.is_root && sent_security_type.is_none();

        if omits_updates_to_post || reads_stored_type {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("eventType".to_string(), Value::Bool(true));
            select.insert("notificationRule".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if reads_stored_type {
                if let Some(event_type) = first_security_rule_type(&matched) {
                    assert_may_set_up_security_rules(&update_by.props, &event_type)?;
                }
            }
            if omits_updates_to_post && !matched.is_empty() {
                let resolved: Vec<(Option<Value>, String)> = matched
                    .iter()
                    .map(|row| resolve_kept_updates_for_row(row, sent_event_type.as_deref()))
                    .collect();
                let first_sig = &resolved[0].1;
                if resolved.iter().any(|(_, sig)| sig != first_sig) {
                    return Err(DbError::BadData(
                        WORKSPACE_RULE_UPDATES_DISAGREE_MESSAGE.to_string(),
                    ));
                }
                if let Some(stored_updates) = resolved[0].0.clone() {
                    if let Some(Value::Object(rule_obj)) =
                        update_by.data.get_mut("notificationRule")
                    {
                        rule_obj.insert("updatesToPost".to_string(), stored_updates);
                    }
                }
            }
        }
        if let Some(event_type) = sent_security_type.filter(|_| !update_by.props.is_root) {
            assert_may_set_up_security_rules(&update_by.props, &event_type)?;
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("eventType".to_string(), Value::Bool(true));
            let matched = ctx
                .service
                .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
                .await?;
            if let Some(event_type) = first_security_rule_type(&matched) {
                assert_may_set_up_security_rules(&delete_by.props, &event_type)?;
            }
        }
        Ok(OnDelete::new(delete_by))
    }

    /// Node clears the two columns in `onUpdateSuccess`, with a write of its own after the
    /// update has passed every check. They are OneUptime's to write (no caller may update
    /// them), so they are added here, once the caller's update is permitted, and never
    /// checked as the caller's: a rule its owner edits is not refused for them. An edit that
    /// leaves `notificationRule` out, or writes it null, keeps them.
    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if update_by
            .data
            .get("notificationRule")
            .is_some_and(|rule| !rule.is_null())
        {
            update_by
                .data
                .insert("brokenSince".to_string(), Value::Null);
            update_by
                .data
                .insert("brokenReason".to_string(), Value::Null);
        }
        Ok(())
    }
}

// ============================================================================
// CustomDomainHooks (StatusPageDomain, DashboardDomain, FormDomain)
// ============================================================================

/// Kind of custom domain table backed by [`CustomDomainHooks`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CustomDomainTableKind {
    StatusPage,
    Dashboard,
    Form,
}

impl CustomDomainTableKind {
    pub(super) fn example_subdomain(self) -> &'static str {
        match self {
            Self::StatusPage => "status",
            Self::Dashboard => "dashboard",
            Self::Form => "report",
        }
    }

    pub(super) fn conflict_tables(self) -> &'static [&'static str] {
        match self {
            Self::StatusPage => &["DashboardDomain", "FormDomain"],
            Self::Dashboard => &["StatusPageDomain", "FormDomain"],
            Self::Form => &["StatusPageDomain", "DashboardDomain", "FormDomain"],
        }
    }
}

/// Validates a plain DNS subdomain label chain (labels 1..=63 ASCII `[a-z0-9-]`,
/// no leading/trailing `-`, total length <= 253).
pub fn is_valid_dns_subdomain(subdomain: &str) -> bool {
    if subdomain.is_empty() || subdomain.len() > 253 {
        return false;
    }
    subdomain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    })
}

/// Normalizes and validates a submitted subdomain matching Node's
/// `StatusPageDomainService.normalizeAndValidateSubdomain` /
/// `DashboardDomainService` / `FormDomainService`.
pub fn normalize_and_validate_subdomain(
    raw: Option<&str>,
    kind: CustomDomainTableKind,
) -> Result<String, DbError> {
    let normalized = raw.unwrap_or("").trim().to_ascii_lowercase();
    if normalized.is_empty() || normalized == "@" {
        return Ok(String::new());
    }
    if !is_valid_dns_subdomain(&normalized) {
        return Err(DbError::BadData(format!(
            "Subdomain {normalized} is not valid. Use a plain subdomain such as \"{}\" — schemes, ports, paths and \"/\" are not allowed.",
            kind.example_subdomain()
        )));
    }
    Ok(normalized)
}

/// Shared custom-domain hooks for `StatusPageDomain`, `DashboardDomain`, and
/// `FormDomain`: verifies the parent `Domain` is verified, normalizes/validates
/// `subdomain`, computes `fullDomain`, enforces cross-kind uniqueness
/// (`CustomDomainConflicts`), generates `cnameVerificationToken`, and resets
/// SSL ordering flags on create.
#[derive(Debug, Clone, Copy)]
pub struct CustomDomainHooks {
    pub(super) kind: CustomDomainTableKind,
}

impl CustomDomainHooks {
    pub const fn new(kind: CustomDomainTableKind) -> Self {
        Self { kind }
    }
}

#[async_trait]
impl ModelHooks for CustomDomainHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let domain_id = create_by
            .data
            .get("domainId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                create_by
                    .data
                    .get("domain")
                    .and_then(ou_db_pg::relation_id::read)
            })
            .ok_or_else(|| DbError::BadData("Please select a valid domain.".to_string()))?;

        let domain_table = find_table("Domain")
            .ok_or_else(|| DbError::Database("Domain table metadata missing.".to_string()))?;
        let mut q = Map::new();
        q.insert("_id".to_string(), Value::String(domain_id.clone()));
        let mut select = Map::new();
        select.insert("domain".to_string(), Value::Bool(true));
        select.insert("isVerified".to_string(), Value::Bool(true));

        let domain_row = ctx
            .service
            .find_by(
                domain_table,
                q,
                Some(&select),
                None,
                0,
                1,
                &root_props(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();

        let Some(domain_row) = domain_row else {
            return Err(DbError::BadData(
                "This domain is not verified. Please verify it in Project Settings > Advanced > Domains."
                    .to_string(),
            ));
        };
        let is_verified = domain_row
            .get("isVerified")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        if !is_verified {
            return Err(DbError::BadData(
                "This domain is not verified. Please verify it in Project Settings > Advanced > Domains."
                    .to_string(),
            ));
        }

        let base_domain = extract_str(domain_row.get("domain"))
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if base_domain.is_empty() {
            return Err(DbError::BadData(
                "Please select a valid domain.".to_string(),
            ));
        }

        let raw_subdomain = extract_str(create_by.data.get("subdomain"));
        let normalized_subdomain =
            normalize_and_validate_subdomain(raw_subdomain.as_deref(), self.kind)?;
        let full_domain = if normalized_subdomain.is_empty() {
            base_domain
        } else {
            format!("{normalized_subdomain}.{base_domain}")
        };

        // Cross-kind uniqueness (`CustomDomainConflicts.assertNameIsFree`).
        for &other_name in self.kind.conflict_tables() {
            if let Some(other_table) = find_table(other_name) {
                let mut cq = Map::new();
                cq.insert("fullDomain".to_string(), Value::String(full_domain.clone()));
                let mut csel = Map::new();
                csel.insert("_id".to_string(), Value::Bool(true));
                if !ctx
                    .service
                    .find_by(
                        other_table,
                        cq,
                        Some(&csel),
                        None,
                        0,
                        1,
                        &root_props(),
                        false,
                    )
                    .await?
                    .rows
                    .is_empty()
                {
                    return Err(DbError::BadData(format!(
                        "{full_domain} is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove {full_domain} where it is used first."
                    )));
                }
            }
        }

        create_by
            .data
            .insert("domainId".to_string(), Value::String(domain_id));
        create_by
            .data
            .insert("subdomain".to_string(), Value::String(normalized_subdomain));
        create_by
            .data
            .insert("fullDomain".to_string(), Value::String(full_domain));
        create_by.data.insert(
            "cnameVerificationToken".to_string(),
            Value::String(Uuid::new_v4().to_string()),
        );
        create_by
            .data
            .insert("isSslOrdered".to_string(), Value::Bool(false));
        create_by
            .data
            .insert("isSslProvisioned".to_string(), Value::Bool(false));
        create_by.data.remove("certificateReissueRequestedAt");

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("subdomain") {
            if self.kind == CustomDomainTableKind::Form {
                return Err(DbError::BadData(
                    "A form domain's subdomain cannot be changed. Add the domain you want, then delete this one."
                        .to_string(),
                ));
            }
            let raw_subdomain = extract_str(update_by.data.get("subdomain"));
            let normalized = normalize_and_validate_subdomain(raw_subdomain.as_deref(), self.kind)?;
            update_by
                .data
                .insert("subdomain".to_string(), Value::String(normalized));
        }
        Ok(OnUpdate::new(update_by))
    }
}

// ============================================================================
// CustomRoleHooks (WorkflowsOfDeletedRoles on delete)
// ============================================================================

pub(super) const WORKFLOWS_RUN_AS_INSTEAD_KEY: &str = "workflowsRunAs";
pub(super) const WORKFLOWS_RUN_AS_INSTEAD_ROLE_KEY: &str = "workflowsRunAsCustomRoleId";

pub(super) const MONITOR_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "MonitorOwnerUser",
    owner_team_table: "MonitorOwnerTeam",
    record_column: "monitorId",
};

pub(super) const STATUS_PAGE_OWNER_PICKS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "StatusPageOwnerUser",
    owner_team_table: "StatusPageOwnerTeam",
    record_column: "statusPageId",
};

pub(super) const ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY: &str =
    "addRecommendedBarColorRules";
pub(super) const RECOMMENDED_STATUS_PAGE_BAR_COLOR_RULES: &[(f64, &str)] = &[
    (100.0, "#22c55e"),
    (99.0, "#fde047"),
    (95.0, "#c2410c"),
    (0.0, "#7f1d1d"),
];

pub(super) async fn attach_picked_owners(
    ctx: HookContext<'_>,
    project_id: &str,
    record_id: &str,
    picks: OwnerPicks<'_>,
    misc_data_props: &Map<String, Value>,
) {
    let user_ids = dedupe_reference_ids(misc_data_props.get("ownerUsers"));
    if !user_ids.is_empty() {
        if let Some(owner_user_table) = find_table(picks.owner_user_table) {
            for user_id in user_ids {
                let mut row = PgRow::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                );
                row.insert(
                    picks.record_column.to_string(),
                    Value::String(record_id.to_string()),
                );
                row.insert("userId".to_string(), Value::String(user_id.clone()));
                row.insert("isOwnerNotified".to_string(), Value::Bool(false));
                if let Err(err) = ctx
                    .service
                    .create_with(owner_user_table, CreateBy::new(row, root_props()))
                    .await
                {
                    tracing::warn!(
                        table = picks.owner_user_table,
                        project_id,
                        record_id,
                        user_id,
                        error = %err,
                        "Failed to attach picked owner user"
                    );
                }
            }
        }
    }

    let team_ids = dedupe_reference_ids(misc_data_props.get("ownerTeams"));
    if !team_ids.is_empty() {
        if let Some(owner_team_table) = find_table(picks.owner_team_table) {
            for team_id in team_ids {
                let mut row = PgRow::new();
                row.insert(
                    "projectId".to_string(),
                    Value::String(project_id.to_string()),
                );
                row.insert(
                    picks.record_column.to_string(),
                    Value::String(record_id.to_string()),
                );
                row.insert("teamId".to_string(), Value::String(team_id.clone()));
                row.insert("isOwnerNotified".to_string(), Value::Bool(false));
                if let Err(err) = ctx
                    .service
                    .create_with(owner_team_table, CreateBy::new(row, root_props()))
                    .await
                {
                    tracing::warn!(
                        table = picks.owner_team_table,
                        project_id,
                        record_id,
                        team_id,
                        error = %err,
                        "Failed to attach picked owner team"
                    );
                }
            }
        }
    }
}

/// Maximum private-user session ceiling in hours (1 year, `MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS`).
pub const MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS: i64 = 24 * 365;
pub const PRIVATE_USER_SESSION_LENGTH_PROBLEM: &str = "Sign readers out after must be a whole number of hours from 1 to 8760, or left empty for no limit.";
pub const STATUS_PAGE_THEMES: &[&str] = &["Light", "Dark", "System"];
pub const STATUS_PAGE_THEME_PROBLEM: &str = "Theme must be Light, Dark or System.";
pub const STATUS_PAGE_VISUAL_THEMES: &[&str] = &["Modern", "Bold", "Minimal", "Compact"];
pub const STATUS_PAGE_VISUAL_THEME_PROBLEM: &str =
    "Visual theme must be Modern, Bold, Minimal or Compact.";
pub const FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE: &str =
    "You have reached the maximum allowed status page limit for the free plan. Please upgrade your plan to add more status pages.";
pub const UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE: &str =
    "Your subscription is unpaid. Please update your payment method and pay all the outstanding invoices to add more status pages.";
/// The status pages a project on the Free plan may have when
/// `ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN` does not say.
pub const ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN: u64 = 1;

pub(super) fn is_valid_email_domain_entry(domain: &str) -> bool {
    if domain.is_empty()
        || domain.len() > 253
        || !domain.contains('.')
        || domain.starts_with('.')
        || domain.ends_with('.')
        || domain.contains("..")
    {
        return false;
    }
    domain.split('.').all(|label| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
    })
}

/// Validates and normalizes `StatusPage` write columns (`privateUserSessionLengthInHours`,
/// `theme`, `visualTheme`, and `allowedSubscriberEmailDomains`) on create and update.
pub fn validate_status_page_write(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(session_len) = data.get("privateUserSessionLengthInHours") {
        if !session_len.is_null() {
            let valid_int = session_len
                .as_i64()
                .filter(|&v| (1..=MAX_PRIVATE_USER_SESSION_LENGTH_IN_HOURS).contains(&v));
            if valid_int.is_none() {
                return Err(DbError::BadData(
                    PRIVATE_USER_SESSION_LENGTH_PROBLEM.to_string(),
                ));
            }
        }
    }

    if let Some(theme_val) = data.get("theme") {
        if !theme_val.is_null() {
            let Some(theme_str) = theme_val.as_str() else {
                return Err(DbError::BadData(STATUS_PAGE_THEME_PROBLEM.to_string()));
            };
            if !STATUS_PAGE_THEMES.contains(&theme_str) {
                return Err(DbError::BadData(STATUS_PAGE_THEME_PROBLEM.to_string()));
            }
        }
    }

    if let Some(visual_val) = data.get("visualTheme") {
        if !visual_val.is_null() {
            let Some(visual_str) = visual_val.as_str() else {
                return Err(DbError::BadData(
                    STATUS_PAGE_VISUAL_THEME_PROBLEM.to_string(),
                ));
            };
            if !STATUS_PAGE_VISUAL_THEMES.contains(&visual_str) {
                return Err(DbError::BadData(
                    STATUS_PAGE_VISUAL_THEME_PROBLEM.to_string(),
                ));
            }
        }
    }

    if let Some(domains_val) = data.get("allowedSubscriberEmailDomains") {
        if !domains_val.is_null() {
            let Some(raw) = domains_val.as_str() else {
                return Err(DbError::BadData(
                    "Allowed subscriber email domains must be a string.".to_string(),
                ));
            };
            let mut normalized: Vec<String> = Vec::new();
            let mut seen: HashSet<String> = HashSet::new();
            for part in raw.split(['\n', ',', ';']) {
                let cleaned = part.trim().trim_start_matches('@').to_ascii_lowercase();
                if cleaned.is_empty() {
                    continue;
                }
                if !is_valid_email_domain_entry(&cleaned) {
                    return Err(DbError::BadData(format!(
                        "Invalid email domain \"{cleaned}\" in allowedSubscriberEmailDomains."
                    )));
                }
                if seen.insert(cleaned.clone()) {
                    normalized.push(cleaned);
                }
            }
            if normalized.is_empty() {
                data.insert("allowedSubscriberEmailDomains".to_string(), Value::Null);
            } else {
                data.insert(
                    "allowedSubscriberEmailDomains".to_string(),
                    Value::String(normalized.join("\n")),
                );
            }
        }
    }

    Ok(())
}

/// Internal `misc_data_props` key carrying server-computed `sendNextReportBy` from
/// `StatusPageHooks::on_before_create` / `on_before_update` into `on_create_permitted` /
/// `on_update_permitted` so plan/column update gates on `sendNextReportBy` are respected.
pub(super) const STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY: &str = "__ou_status_page_send_next_report_by";

pub(super) fn add_calendar_days_tz(dt: DateTime<Tz>, days: i64) -> DateTime<Tz> {
    let target_date = if days >= 0 {
        dt.date_naive()
            .checked_add_days(Days::new(days as u64))
            .unwrap_or_else(|| dt.date_naive())
    } else {
        dt.date_naive()
            .checked_sub_days(Days::new(days.unsigned_abs()))
            .unwrap_or_else(|| dt.date_naive())
    };
    let naive = target_date.and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(days)))
}

pub(super) fn days_in_month_for_report(year: i32, month: u32) -> u32 {
    let next = if month == 12 {
        NaiveDate::from_ymd_opt(year + 1, 1, 1)
    } else {
        NaiveDate::from_ymd_opt(year, month + 1, 1)
    };
    let cur = NaiveDate::from_ymd_opt(year, month, 1);
    match (cur, next) {
        (Some(c), Some(n)) => u32::try_from((n - c).num_days()).unwrap_or(28),
        _ => 28,
    }
}

pub(super) fn add_months_tz_for_report(dt: DateTime<Tz>, months: i32) -> DateTime<Tz> {
    let total_months = (dt.year() * 12 + (dt.month0() as i32)).saturating_add(months);
    let new_year = total_months.div_euclid(12);
    let new_month0 = total_months.rem_euclid(12) as u32;
    let max_day = days_in_month_for_report(new_year, new_month0 + 1);
    let new_day = dt.day().min(max_day);
    let naive = NaiveDate::from_ymd_opt(new_year, new_month0 + 1, new_day)
        .unwrap_or_else(|| dt.date_naive())
        .and_time(dt.time());
    dt.timezone()
        .from_local_datetime(&naive)
        .earliest()
        .or_else(|| {
            let shifted = naive + ChronoDuration::hours(1);
            dt.timezone().from_local_datetime(&shifted).earliest()
        })
        .unwrap_or_else(|| ou_tz::later(dt, ChronoDuration::try_days(i64::from(months) * 30)))
}

pub(super) fn parse_report_recurring_spec(interval_json: Option<&Value>) -> (&str, i64) {
    let val_obj = interval_json.and_then(|v| v.get("value").or(Some(v)));
    let interval_type = val_obj
        .and_then(|v| v.get("intervalType"))
        .and_then(Value::as_str)
        .unwrap_or("Week");
    let count = val_obj
        .and_then(|v| v.get("intervalCount"))
        .and_then(|c| c.get("value").or(Some(c)))
        .and_then(Value::as_i64)
        .unwrap_or(1)
        .max(1);
    (interval_type, count)
}

/// Computes the next calendar-aware, DST-preserving `StatusPage.sendNextReportBy`
/// strictly after `now` in `tz_name` (matching `StatusPageService.ts` and
/// `ou-workers::executors::status_page_subscribers::compute_initial_next_report_date`,
/// `#14446`).
pub fn compute_status_page_send_next_report_by(
    report_start_date_time: Option<DateTime<Utc>>,
    interval_json: Option<&Value>,
    tz_name: Option<&str>,
    now: DateTime<Utc>,
) -> DateTime<Utc> {
    let tz: Tz = tz_name
        .and_then(|s| s.trim().parse::<Tz>().ok())
        .unwrap_or(ou_tz::UTC);
    let (interval_type, count) = parse_report_recurring_spec(interval_json);

    let anchor = report_start_date_time.unwrap_or(now).with_timezone(&tz);
    let now_tz = now.with_timezone(&tz);
    if anchor > now_tz {
        return anchor.with_timezone(&Utc);
    }

    for step in 1..=2000i64 {
        let candidate = match interval_type {
            "Hour" | "Hours" => ou_tz::later(
                anchor,
                ChronoDuration::try_hours(count.saturating_mul(step)),
            ),
            "Day" | "Days" => add_calendar_days_tz(anchor, count.saturating_mul(step)),
            "Week" | "Weeks" => {
                add_calendar_days_tz(anchor, count.saturating_mul(step).saturating_mul(7))
            }
            "Month" | "Months" => add_months_tz_for_report(
                anchor,
                i32::try_from(count.saturating_mul(step)).unwrap_or(1),
            ),
            "Year" | "Years" => add_months_tz_for_report(
                anchor,
                i32::try_from(count.saturating_mul(step).saturating_mul(12)).unwrap_or(12),
            ),
            _ => add_calendar_days_tz(anchor, step.saturating_mul(7)),
        };
        if candidate > now_tz {
            return candidate.with_timezone(&Utc);
        }
    }
    add_calendar_days_tz(now_tz, 7).with_timezone(&Utc)
}

pub(super) fn read_report_interval_field(data: &PgRow) -> Option<Value> {
    data.get("reportRecurringInterval")
        .or_else(|| data.get("reportRecurringTime"))
        .filter(|v| !v.is_null())
        .cloned()
}

pub(super) fn stored_bool_value(value: Option<&Value>) -> Option<bool> {
    match value? {
        Value::Bool(b) => Some(*b),
        Value::Number(n) => n.as_i64().map(|v| v != 0),
        Value::String(s) => match s.trim().to_ascii_lowercase().as_str() {
            "true" | "t" | "yes" | "y" | "on" | "1" => Some(true),
            "false" | "f" | "no" | "n" | "off" | "0" => Some(false),
            _ => None,
        },
        _ => None,
    }
}

/// `StatusPage` hooks (`StatusPageService`):
/// - On create: validates write settings (`privateUserSessionLengthInHours`, `theme`,
///   `visualTheme`, `allowedSubscriberEmailDomains`), enforces billing unpaid & Free-plan
///   limits, defaults `downtimeMonitorStatuses` to every non-operational `MonitorStatus` of
///   the project so new status pages count outages accurately (`#14443`), fills default bar color,
///   theme (`System`), visual theme (`Modern`), and subscriber footer text, computes
///   `sendNextReportBy` when reporting is enabled, and checks picked
///   `miscDataProps.ownerUsers` / `ownerTeams`.
/// - On update: validates write settings (`privateUserSessionLengthInHours`, `theme`,
///   `visualTheme`, `allowedSubscriberEmailDomains`) and recomputes or clears `sendNextReportBy`
///   when reporting settings change.
/// - On create success: seeds recommended `StatusPageHistoryChartBarColorRule` rows when
///   `miscDataProps.addRecommendedBarColorRules == true` (all-or-none) and attaches picked owners.
#[derive(Debug, Clone, Copy)]
pub struct StatusPageHooks {
    pub(super) billing_enabled: bool,
    /// The status pages a project on the Free plan may have
    /// (`ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN`).
    pub(super) free_plan_limit: u64,
}

impl Default for StatusPageHooks {
    fn default() -> Self {
        Self::new(false)
    }
}

impl StatusPageHooks {
    /// Creates `StatusPageHooks` configured with whether billing limits are enabled.
    pub const fn new(billing_enabled: bool) -> Self {
        Self {
            billing_enabled,
            free_plan_limit: ALLOWED_STATUS_PAGE_COUNT_IN_FREE_PLAN,
        }
    }

    /// The same, letting a project on the Free plan have `limit` status pages.
    pub const fn with_free_plan_limit(mut self, limit: u64) -> Self {
        self.free_plan_limit = limit;
        self
    }
}

#[async_trait]
impl ModelHooks for StatusPageHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // Only this hook says when the next report is due, a stage later: never the request.
        create_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY);
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "The status page has no project.".to_string(),
            ));
        };

        validate_status_page_write(&mut create_by.data)?;

        let billing_enabled = self.billing_enabled || ctx.service.rbac().is_billing_enabled;
        if billing_enabled && !create_by.props.is_root && !create_by.props.is_master_admin {
            let mut is_free_plan = create_by.props.current_plan == Some(PlanType::Free);
            if let Some(project_table) = find_table("Project") {
                let mut pq = Map::new();
                pq.insert("_id".to_string(), Value::String(project_id.clone()));
                let mut psel = Map::new();
                psel.insert("planName".to_string(), Value::Bool(true));
                psel.insert(
                    "paymentProviderSubscriptionStatus".to_string(),
                    Value::Bool(true),
                );
                if let Some(project) = ctx
                    .service
                    .find_by(
                        project_table,
                        pq,
                        Some(&psel),
                        None,
                        0,
                        1,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows
                    .into_iter()
                    .next()
                {
                    let sub_status = project
                        .get("paymentProviderSubscriptionStatus")
                        .and_then(Value::as_str)
                        .map(str::to_ascii_lowercase);
                    if matches!(sub_status.as_deref(), Some("unpaid" | "past_due")) {
                        return Err(DbError::BadData(
                            UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE.to_string(),
                        ));
                    }
                    if project
                        .get("planName")
                        .and_then(Value::as_str)
                        .is_some_and(|p| p.eq_ignore_ascii_case("Free"))
                    {
                        is_free_plan = true;
                    }
                }
            }
            if is_free_plan {
                let mut count_q = Map::new();
                count_q.insert("projectId".to_string(), Value::String(project_id.clone()));
                let count = ctx
                    .service
                    .count_by(
                        ctx.table,
                        count_q,
                        None,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .count;
                if count >= self.free_plan_limit {
                    return Err(DbError::BadData(
                        FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE.to_string(),
                    ));
                }
            }
        }

        check_owners_picked_on_create(
            ctx,
            STATUS_PAGE_OWNER_PICKS,
            &create_by.data,
            &create_by.misc_data_props,
            &create_by.props,
        )
        .await?;

        if stored_bool_value(create_by.data.get("enableSmsSubscribers")) == Some(true) {
            assert_project_sms_notifications_enabled(ctx, &project_id).await?;
        }

        if create_by
            .data
            .get("downtimeMonitorStatuses")
            .is_none_or(Value::is_null)
        {
            if let Some(status_table) = find_table("MonitorStatus") {
                let mut q = Map::new();
                q.insert("projectId".to_string(), Value::String(project_id));
                let mut sel = Map::new();
                sel.insert("_id".to_string(), Value::Bool(true));
                sel.insert("isOperationalState".to_string(), Value::Bool(true));

                let rows = ctx
                    .service
                    .find_by(
                        status_table,
                        q,
                        Some(&sel),
                        None,
                        0,
                        LIMIT_PER_PROJECT,
                        &InteractionProps::root_no_hooks(),
                        false,
                    )
                    .await?
                    .rows;
                let non_operational: Vec<Value> = rows
                    .into_iter()
                    .filter(|row| {
                        row.get("isOperationalState").and_then(Value::as_bool) != Some(true)
                    })
                    .filter_map(|row| row.get("_id").and_then(ou_db_pg::relation_id::read))
                    .map(Value::String)
                    .collect();
                create_by.data.insert(
                    "downtimeMonitorStatuses".to_string(),
                    Value::Array(non_operational),
                );
            }
        }

        if create_by
            .data
            .get("defaultBarColor")
            .is_none_or(Value::is_null)
        {
            create_by.data.insert(
                "defaultBarColor".to_string(),
                Value::String("#2ab57d".to_string()),
            );
        }

        if create_by.data.get("theme").is_none_or(Value::is_null) {
            create_by
                .data
                .insert("theme".to_string(), Value::String("System".to_string()));
        }

        if create_by.data.get("visualTheme").is_none_or(Value::is_null) {
            create_by.data.insert(
                "visualTheme".to_string(),
                Value::String("Modern".to_string()),
            );
        }

        if !create_by
            .data
            .contains_key("enableCustomSubscriberEmailNotificationFooterText")
        {
            create_by.data.insert(
                "enableCustomSubscriberEmailNotificationFooterText".to_string(),
                Value::Bool(false),
            );
        }

        if is_missing_str(create_by.data.get("subscriberEmailNotificationFooterText")) {
            let page_label = extract_str(create_by.data.get("pageTitle"))
                .or_else(|| extract_str(create_by.data.get("name")))
                .unwrap_or_else(|| "Status Page".to_string());
            create_by.data.insert(
                "subscriberEmailNotificationFooterText".to_string(),
                Value::String(format!(
                    "This is an automated email sent to you because you are subscribed to {page_label}"
                )),
            );
        }

        // Normalize `reportRecurringTime` alias onto the real `reportRecurringInterval` column.
        if let Some(alias_interval) = create_by.data.remove("reportRecurringTime") {
            if !create_by.data.contains_key("reportRecurringInterval") {
                create_by
                    .data
                    .insert("reportRecurringInterval".to_string(), alias_interval);
            }
        }

        if stored_bool_value(create_by.data.get("isReportEnabled")) == Some(true)
            && create_by
                .data
                .get("sendNextReportBy")
                .is_none_or(Value::is_null)
        {
            let start = parse_timestamp(create_by.data.get("reportStartDateTime"));
            let interval = read_report_interval_field(&create_by.data);
            let tz = extract_str(create_by.data.get("reportTimezone"));
            let next_report = compute_status_page_send_next_report_by(
                start,
                interval.as_ref(),
                tz.as_deref(),
                Utc::now(),
            );
            create_by.misc_data_props.insert(
                STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY.to_string(),
                Value::String(next_report.to_rfc3339_opts(SecondsFormat::Millis, true)),
            );
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if let Some(next_val) = on_create
            .create_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY)
        {
            on_create
                .create_by
                .data
                .insert("sendNextReportBy".to_string(), next_val);
        }
        Ok(())
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let Some(project_id) = created
            .get("projectId")
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| on_create.create_by.props.normalized_tenant_id())
        else {
            return Ok(created);
        };
        let Some(status_page_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };

        if on_create
            .create_by
            .misc_data_props
            .get(ADD_RECOMMENDED_BAR_COLOR_RULES_MISC_DATA_KEY)
            .and_then(Value::as_bool)
            == Some(true)
        {
            if let Some(rule_table) = find_table("StatusPageHistoryChartBarColorRule") {
                let mut created_rule_ids: Vec<String> = Vec::new();
                let mut failed = false;
                for (idx, (pct, color)) in
                    RECOMMENDED_STATUS_PAGE_BAR_COLOR_RULES.iter().enumerate()
                {
                    let mut rule = PgRow::new();
                    rule.insert("projectId".to_string(), Value::String(project_id.clone()));
                    rule.insert(
                        "statusPageId".to_string(),
                        Value::String(status_page_id.clone()),
                    );
                    rule.insert("uptimePercentGreaterThanOrEqualTo".to_string(), json!(pct));
                    rule.insert("barColor".to_string(), Value::String((*color).to_string()));
                    rule.insert("order".to_string(), json!((idx + 1) as i64));

                    match ctx
                        .service
                        .create_with(rule_table, CreateBy::new(rule, root_props()))
                        .await
                    {
                        Ok(res) => {
                            if let Some(id) =
                                res.record.get("_id").and_then(ou_db_pg::relation_id::read)
                            {
                                created_rule_ids.push(id);
                            }
                        }
                        Err(err) => {
                            tracing::error!(
                                project_id = %project_id,
                                status_page_id = %status_page_id,
                                error = %err,
                                "Error adding recommended bar color rules in StatusPageHooks::on_create_success"
                            );
                            failed = true;
                            break;
                        }
                    }
                }
                if failed {
                    for rule_id in created_rule_ids {
                        let mut dq = Map::new();
                        dq.insert("_id".to_string(), Value::String(rule_id));
                        let _ = ctx
                            .service
                            .delete_by(rule_table, DeleteBy::new(dq, root_props()))
                            .await;
                    }
                }
            }
        }

        attach_picked_owners(
            ctx,
            &project_id,
            &status_page_id,
            STATUS_PAGE_OWNER_PICKS,
            &on_create.create_by.misc_data_props,
        )
        .await;

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // Only this hook says when the next report is due, a stage later: never the request.
        update_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY);
        validate_status_page_write(&mut update_by.data)?;

        // Normalize `reportRecurringTime` alias onto `reportRecurringInterval`.
        if let Some(alias_interval) = update_by.data.remove("reportRecurringTime") {
            if !update_by.data.contains_key("reportRecurringInterval") {
                update_by
                    .data
                    .insert("reportRecurringInterval".to_string(), alias_interval);
            }
        }

        let enabling_sms =
            stored_bool_value(update_by.data.get("enableSmsSubscribers")) == Some(true);
        let report_schedule_touched = update_by.data.contains_key("isReportEnabled")
            || update_by.data.contains_key("reportStartDateTime")
            || update_by.data.contains_key("reportRecurringInterval")
            || update_by.data.contains_key("reportTimezone");
        let caller_wrote_send_next = update_by.data.contains_key("sendNextReportBy");
        let needs_report_calc = report_schedule_touched && !caller_wrote_send_next;

        let mut per_page_report_updates: Vec<(Uuid, Value)> = Vec::new();

        if enabling_sms || needs_report_calc {
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            select.insert("projectId".to_string(), Value::Bool(true));
            if needs_report_calc {
                select.insert("isReportEnabled".to_string(), Value::Bool(true));
                select.insert("reportStartDateTime".to_string(), Value::Bool(true));
                select.insert("reportRecurringInterval".to_string(), Value::Bool(true));
                select.insert("reportTimezone".to_string(), Value::Bool(true));
            }

            let matched = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;

            if enabling_sms {
                let mut checked_projects = HashSet::new();
                for row in &matched {
                    if let Some(pid) = row.get("projectId").and_then(ou_db_pg::relation_id::read) {
                        if checked_projects.insert(pid.to_ascii_lowercase()) {
                            assert_project_sms_notifications_enabled(ctx, &pid).await?;
                        }
                    }
                }
            }

            if needs_report_calc && !matched.is_empty() {
                let now = Utc::now();
                let mut computed: Vec<(Uuid, Option<Value>)> = Vec::with_capacity(matched.len());
                for stored in &matched {
                    let Some(row_id) = stored
                        .get("_id")
                        .and_then(ou_db_pg::relation_id::read)
                        .and_then(|s| Uuid::parse_str(&s).ok())
                    else {
                        continue;
                    };
                    let val = compute_send_next_report_for_row(&update_by.data, stored, now);
                    computed.push((row_id, val));
                }

                if let Some((_, first_val)) = computed.first() {
                    let all_same = computed.iter().all(|(_, v)| v == first_val);
                    if all_same {
                        if let Some(val) = first_val.clone() {
                            update_by
                                .misc_data_props
                                .insert(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY.to_string(), val);
                        }
                    } else {
                        for (id, maybe_val) in computed {
                            if let Some(val) = maybe_val {
                                per_page_report_updates.push((id, val));
                            }
                        }
                    }
                }
            }
        }

        if per_page_report_updates.is_empty() {
            Ok(OnUpdate::new(update_by))
        } else {
            Ok(OnUpdate::with_carry_forward(
                update_by,
                CarryForward::new(StatusPagePerRowReportCarry(per_page_report_updates)),
            ))
        }
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(next_val) = update_by
            .misc_data_props
            .remove(STATUS_PAGE_SEND_NEXT_REPORT_BY_KEY)
        {
            update_by
                .data
                .insert("sendNextReportBy".to_string(), next_val);
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(StatusPagePerRowReportCarry(entries)) = on_update
            .carry_forward
            .take::<StatusPagePerRowReportCarry>()
        else {
            return Ok(());
        };
        let updated_set: HashSet<Uuid> = updated_ids.iter().copied().collect();
        for (page_id, send_next_val) in entries {
            if !updated_set.contains(&page_id) {
                continue;
            }
            let mut q = Map::new();
            q.insert("_id".to_string(), Value::String(page_id.to_string()));
            let mut data = PgRow::new();
            data.insert("sendNextReportBy".to_string(), send_next_val);
            ctx.service
                .update_by(
                    ctx.table,
                    UpdateBy::new(q, data, InteractionProps::root_no_hooks()),
                )
                .await?;
        }
        Ok(())
    }
}

/// Refusal when enabling SMS subscribers on a StatusPage while the project has SMS disabled
/// (`STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE`).
pub const STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE: &str = "Visitors can't subscribe by SMS while SMS is off in this project. A project owner, a Billing Admin or someone with Manage Billing can turn it on in Project Settings > Notifications > Notification Channels.";

struct StatusPagePerRowReportCarry(Vec<(Uuid, Value)>);

async fn assert_project_sms_notifications_enabled(
    ctx: HookContext<'_>,
    project_id: &str,
) -> Result<(), DbError> {
    let Some(project_table) = find_table("Project") else {
        return Ok(());
    };
    let mut pq = Map::new();
    pq.insert("_id".to_string(), Value::String(project_id.to_string()));
    let mut psel = Map::new();
    psel.insert("enableSmsNotifications".to_string(), Value::Bool(true));
    let enabled = ctx
        .service
        .find_by(
            project_table,
            pq,
            Some(&psel),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?
        .rows
        .first()
        .and_then(|row| row.get("enableSmsNotifications"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if !enabled {
        return Err(DbError::BadData(
            STATUS_PAGE_SMS_SUBSCRIPTIONS_SMS_OFF_MESSAGE.to_string(),
        ));
    }
    Ok(())
}

fn compute_send_next_report_for_row(
    patch: &PgRow,
    stored: &PgRow,
    now: DateTime<Utc>,
) -> Option<Value> {
    let effective_enabled = if patch.contains_key("isReportEnabled") {
        stored_bool_value(patch.get("isReportEnabled")).unwrap_or(false)
    } else {
        stored_bool_value(stored.get("isReportEnabled")).unwrap_or(false)
    };
    if !effective_enabled {
        return patch.contains_key("isReportEnabled").then_some(Value::Null);
    }
    let effective_start = if patch.contains_key("reportStartDateTime") {
        parse_timestamp(patch.get("reportStartDateTime"))
    } else {
        parse_timestamp(stored.get("reportStartDateTime"))
    };
    let effective_interval = if patch.contains_key("reportRecurringInterval") {
        read_report_interval_field(patch)
    } else {
        read_report_interval_field(stored)
    };
    let effective_tz = if patch.contains_key("reportTimezone") {
        extract_str(patch.get("reportTimezone"))
    } else {
        extract_str(stored.get("reportTimezone"))
    };
    let next_report = compute_status_page_send_next_report_by(
        effective_start,
        effective_interval.as_ref(),
        effective_tz.as_deref(),
        now,
    );
    Some(Value::String(
        next_report.to_rfc3339_opts(SecondsFormat::Millis, true),
    ))
}
