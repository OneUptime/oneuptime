//! StatusPageResourceHooks, StatusPageGroupHooks, and PrivateUserHooks.

use super::*;

// ============================================================================
// Shared relation-key helper & StatusPageResourceHooks (#14443 Finding 9)
// ============================================================================

/// Reads an ID from either the ID column (`id_key`) or relation key (`rel_key`),
/// rejecting disagreement when both are present and non-null, and normalizing
/// into `id_key`.
pub(super) fn read_consistent_relation_into(
    data: &mut PgRow,
    id_key: &str,
    rel_key: &str,
    label: &str,
) -> Result<(bool, Option<String>), DbError> {
    let touched = data.contains_key(id_key) || data.contains_key(rel_key);
    let from_id = data.get(id_key).and_then(ou_db_pg::relation_id::read);
    let from_rel = data.get(rel_key).and_then(ou_db_pg::relation_id::read);
    if let (Some(a), Some(b)) = (&from_id, &from_rel) {
        if !a.eq_ignore_ascii_case(b) {
            return Err(DbError::BadData(format!(
                "{label} ID mismatch between {id_key} and {rel_key}."
            )));
        }
    }
    let resolved = from_id.or(from_rel);
    if let Some(ref id) = resolved {
        data.insert(id_key.to_string(), Value::String(id.clone()));
    }
    Ok((touched, resolved))
}

pub const STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE: &str =
    "A status page resource shows a monitor or a monitor group, not both. Send one of them.";
pub const STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this one has neither. Send the monitor or the monitor group it shows.";
pub const STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this change leaves it with neither. Send the monitor or the monitor group it shows in the same change.";

pub(super) fn duplicate_status_page_resource_error(is_monitor: bool) -> DbError {
    let thing = if is_monitor {
        "monitor"
    } else {
        "monitor group"
    };
    DbError::BadData(format!(
        "This {thing} is already added to this status page. A {thing} can only be added once so it is not shown twice to your customers."
    ))
}

/// Validates target exclusivity & presence for a `StatusPageResource` create write.
pub fn validate_status_page_resource_targets_on_create(
    data: &mut PgRow,
) -> Result<(Option<String>, Option<String>), DbError> {
    let (_, monitor_id) = read_consistent_relation_into(data, "monitorId", "monitor", "Monitor")?;
    let (_, monitor_group_id) =
        read_consistent_relation_into(data, "monitorGroupId", "monitorGroup", "Monitor Group")?;
    if monitor_id.is_some() && monitor_group_id.is_some() {
        return Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string(),
        ));
    }
    if monitor_id.is_none() && monitor_group_id.is_none() {
        return Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE.to_string(),
        ));
    }
    Ok((monitor_id, monitor_group_id))
}

/// `StatusPageResource` hooks (`StatusPageResourceService`):
/// - Enforces single target (monitor XOR monitor group), rejects duplicates per status page,
///   appends `order` on create, prevents clearing targets on update, and requires `_id` on
///   non-root delete.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageResourceHooks;

#[async_trait]
impl ModelHooks for StatusPageResourceHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData(
                "Status Page Resource statusPageId is required".to_string(),
            ));
        };

        let (monitor_id, monitor_group_id) =
            validate_status_page_resource_targets_on_create(&mut create_by.data)?;

        let mut dup_q = Map::new();
        dup_q.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.clone()),
        );
        let is_monitor = if let Some(ref mid) = monitor_id {
            dup_q.insert("monitorId".to_string(), Value::String(mid.clone()));
            true
        } else if let Some(ref mgid) = monitor_group_id {
            dup_q.insert("monitorGroupId".to_string(), Value::String(mgid.clone()));
            false
        } else {
            true
        };
        let mut sel = Map::new();
        sel.insert("_id".to_string(), Value::Bool(true));
        let existing = ctx
            .service
            .find_by(
                ctx.table,
                dup_q,
                Some(&sel),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows;
        if !existing.is_empty() {
            return Err(duplicate_status_page_resource_error(is_monitor));
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert("statusPageId".to_string(), Value::String(status_page_id));
            // Node's getOrderList: a resource in no group goes after the page's other
            // resources in no group, not after every resource of the page.
            let group = create_by
                .data
                .get("statusPageGroupId")
                .or_else(|| create_by.data.get("statusPageGroup"))
                .and_then(ou_db_pg::relation_id::read)
                .map_or_else(|| json!({ "_type": "IsNull" }), Value::String);
            scope.insert("statusPageGroupId".to_string(), group);
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let (touched_monitor, new_monitor_id) =
            read_consistent_relation_into(&mut update_by.data, "monitorId", "monitor", "Monitor")?;
        let (touched_group, new_group_id) = read_consistent_relation_into(
            &mut update_by.data,
            "monitorGroupId",
            "monitorGroup",
            "Monitor Group",
        )?;
        if new_monitor_id.is_some() && new_group_id.is_some() {
            return Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string(),
            ));
        }
        // Switching target kind clears the opposite target column automatically.
        if new_monitor_id.is_some() {
            update_by
                .data
                .insert("monitorGroupId".to_string(), Value::Null);
            update_by.data.remove("monitorGroup");
        } else if new_group_id.is_some() {
            update_by.data.insert("monitorId".to_string(), Value::Null);
            update_by.data.remove("monitor");
        }

        if touched_monitor || touched_group {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("statusPageId".to_string(), Value::Bool(true));
            sel.insert("monitorId".to_string(), Value::Bool(true));
            sel.insert("monitorGroupId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                let row_id = row
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let page_id = row
                    .get("statusPageId")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let effective_monitor = if new_monitor_id.is_some() {
                    new_monitor_id.clone()
                } else if new_group_id.is_some() || touched_monitor {
                    None
                } else {
                    row.get("monitorId").and_then(ou_db_pg::relation_id::read)
                };
                let effective_group = if new_group_id.is_some() {
                    new_group_id.clone()
                } else if new_monitor_id.is_some() || touched_group {
                    None
                } else {
                    row.get("monitorGroupId")
                        .and_then(ou_db_pg::relation_id::read)
                };
                if effective_monitor.is_none() && effective_group.is_none() {
                    return Err(DbError::BadData(
                        STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE.to_string(),
                    ));
                }
                if !page_id.is_empty() {
                    let mut dup_q = Map::new();
                    dup_q.insert("statusPageId".to_string(), Value::String(page_id));
                    let is_monitor = if let Some(ref mid) = effective_monitor {
                        dup_q.insert("monitorId".to_string(), Value::String(mid.clone()));
                        true
                    } else if let Some(ref mgid) = effective_group {
                        dup_q.insert("monitorGroupId".to_string(), Value::String(mgid.clone()));
                        false
                    } else {
                        continue;
                    };
                    let mut dup_sel = Map::new();
                    dup_sel.insert("_id".to_string(), Value::Bool(true));
                    let dups = ctx
                        .service
                        .find_by(
                            ctx.table,
                            dup_q,
                            Some(&dup_sel),
                            None,
                            0,
                            10,
                            &InteractionProps::root_no_hooks(),
                            false,
                        )
                        .await?
                        .rows;
                    if dups.iter().any(|d| {
                        d.get("_id")
                            .and_then(ou_db_pg::relation_id::read)
                            .is_some_and(|id| !id.eq_ignore_ascii_case(&row_id))
                    }) {
                        return Err(duplicate_status_page_resource_error(is_monitor));
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && !delete_by.query.contains_key("_id") {
            return Err(DbError::BadData(
                "_id should be present when deleting status page resource. Please try the delete with objectId"
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// StatusPageGroupHooks (#14443 Finding 9)
// ============================================================================

pub const STATUS_PAGE_GROUP_MAX_NESTING_DEPTH: usize = 10;
pub const STATUS_PAGE_GROUP_AGGREGATIONS: &[&str] =
    &["Worst Status", "Partial Outage", "Threshold", "Best Status"];

/// Validates `statusAggregation` and `offlineThresholdPercent` on `StatusPageGroup` writes.
pub fn validate_status_page_group_aggregation(data: &PgRow) -> Result<(), DbError> {
    if let Some(agg) = data.get("statusAggregation") {
        if !agg.is_null() {
            let valid = agg
                .as_str()
                .is_some_and(|s| STATUS_PAGE_GROUP_AGGREGATIONS.contains(&s));
            if !valid {
                return Err(DbError::BadData(format!(
                    "Status Aggregation must be one of: {}.",
                    STATUS_PAGE_GROUP_AGGREGATIONS.join(", ")
                )));
            }
        }
    }
    if let Some(thresh) = data.get("offlineThresholdPercent") {
        if !thresh.is_null() {
            let valid_num = match thresh {
                Value::Number(n) => n.as_i64().filter(|&v| (1..=100).contains(&v)),
                Value::String(s) => {
                    let trimmed = s.trim();
                    if trimmed.is_empty() {
                        None
                    } else {
                        trimmed
                            .parse::<i64>()
                            .ok()
                            .filter(|&v| (1..=100).contains(&v))
                    }
                }
                _ => None,
            };
            if valid_num.is_none() {
                return Err(DbError::BadData(
                    "Offline Threshold (%) must be a whole number between 1 and 100.".to_string(),
                ));
            }
        }
    }
    Ok(())
}

/// Pure parent-chain cycle and nesting-depth check matching `StatusPageGroupService.assertParentIsValid`.
pub fn validate_group_parent_chain(
    group_id: Option<&str>,
    parent_id: &str,
    groups_on_page: &[(String, Option<String>)],
) -> Result<(), DbError> {
    if group_id.is_some_and(|gid| gid.eq_ignore_ascii_case(parent_id)) {
        return Err(DbError::BadData(
            "A group cannot be its own parent group.".to_string(),
        ));
    }
    let parent_by_id: HashMap<String, Option<String>> = groups_on_page
        .iter()
        .map(|(id, p)| {
            (
                id.to_ascii_lowercase(),
                p.as_ref().map(|s| s.to_ascii_lowercase()),
            )
        })
        .collect();
    let mut children_by_parent: HashMap<String, Vec<String>> = HashMap::new();
    for (id, parent) in &parent_by_id {
        if let Some(p) = parent {
            children_by_parent
                .entry(p.clone())
                .or_default()
                .push(id.clone());
        }
    }

    // Walk ancestors of `parent_id` (stopping on cycle to prevent infinite loop).
    let parent_lower = parent_id.to_ascii_lowercase();
    let group_lower = group_id.map(str::to_ascii_lowercase);
    let mut ancestors: Vec<String> = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(parent_lower.clone());
    let mut cursor = parent_by_id.get(&parent_lower).and_then(Clone::clone);
    while let Some(anc) = cursor {
        if !visited.insert(anc.clone()) {
            break;
        }
        ancestors.push(anc.clone());
        cursor = parent_by_id.get(&anc).and_then(Clone::clone);
    }

    if let Some(ref gl) = group_lower {
        if ancestors.iter().any(|a| a == gl) {
            return Err(DbError::BadData(
                "This group cannot be nested under one of its own sub groups.".to_string(),
            ));
        }
    }

    // Compute deepest descendant offset of `group_id` if moving an existing group.
    let mut deepest_descendant_offset: usize = 0;
    if let Some(ref gl) = group_lower {
        let mut stack: Vec<(String, usize)> = vec![(gl.clone(), 0)];
        let mut seen_desc: HashSet<String> = HashSet::new();
        seen_desc.insert(gl.clone());
        while let Some((node, offset)) = stack.pop() {
            deepest_descendant_offset = deepest_descendant_offset.max(offset);
            if let Some(kids) = children_by_parent.get(&node) {
                for kid in kids {
                    if seen_desc.insert(kid.clone()) {
                        stack.push((kid.clone(), offset + 1));
                    }
                }
            }
        }
    }

    let depth_of_new_parent = ancestors.len() + 1;
    if depth_of_new_parent + deepest_descendant_offset >= STATUS_PAGE_GROUP_MAX_NESTING_DEPTH {
        return Err(DbError::BadData(format!(
            "Status page groups can only be nested {STATUS_PAGE_GROUP_MAX_NESTING_DEPTH} levels deep."
        )));
    }
    Ok(())
}

/// `StatusPageGroup` hooks (`StatusPageGroupService`):
/// - Validates `statusAggregation` and `offlineThresholdPercent`.
/// - Validates `parentStatusPageGroupId` (not self, exists on same status page, no cycle,
///   depth < 10 levels including moved subtree).
/// - Appends `order` on create and requires `_id` on non-root delete.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageGroupHooks;

impl StatusPageGroupHooks {
    pub(super) async fn assert_parent_valid(
        ctx: HookContext<'_>,
        group_id: Option<&str>,
        parent_id: &str,
        status_page_id: &str,
    ) -> Result<(), DbError> {
        if group_id.is_some_and(|gid| gid.eq_ignore_ascii_case(parent_id)) {
            return Err(DbError::BadData(
                "A group cannot be its own parent group.".to_string(),
            ));
        }
        let mut pq = Map::new();
        pq.insert("_id".to_string(), Value::String(parent_id.to_string()));
        let mut psel = Map::new();
        psel.insert("_id".to_string(), Value::Bool(true));
        psel.insert("statusPageId".to_string(), Value::Bool(true));
        let parent = ctx
            .service
            .find_by(
                ctx.table,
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
            .ok_or_else(|| DbError::BadData("Parent group not found.".to_string()))?;

        let parent_page_id = parent
            .get("statusPageId")
            .and_then(ou_db_pg::relation_id::read)
            .unwrap_or_default();
        if !parent_page_id.eq_ignore_ascii_case(status_page_id) {
            return Err(DbError::BadData(
                "Parent group must belong to the same status page.".to_string(),
            ));
        }

        let mut gq = Map::new();
        gq.insert(
            "statusPageId".to_string(),
            Value::String(status_page_id.to_string()),
        );
        let mut gsel = Map::new();
        gsel.insert("_id".to_string(), Value::Bool(true));
        gsel.insert("parentStatusPageGroupId".to_string(), Value::Bool(true));
        let rows = ctx
            .service
            .find_by(
                ctx.table,
                gq,
                Some(&gsel),
                None,
                0,
                LIMIT_PER_PROJECT,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows;
        let pairs: Vec<(String, Option<String>)> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row.get("_id").and_then(ou_db_pg::relation_id::read)?;
                let pid = row
                    .get("parentStatusPageGroupId")
                    .and_then(ou_db_pg::relation_id::read);
                Some((id, pid))
            })
            .collect();
        validate_group_parent_chain(group_id, parent_id, &pairs)
    }
}

#[async_trait]
impl ModelHooks for StatusPageGroupHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let (_, status_page_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageId",
            "statusPage",
            "Status Page",
        )?;
        let Some(status_page_id) = status_page_id else {
            return Err(DbError::BadData(
                "Status Page Group statusPageId is required".to_string(),
            ));
        };

        validate_status_page_group_aggregation(&create_by.data)?;

        let (_, parent_id) = read_consistent_relation_into(
            &mut create_by.data,
            "parentStatusPageGroupId",
            "parentStatusPageGroup",
            "Parent Group",
        )?;
        if let Some(ref pid) = parent_id {
            Self::assert_parent_valid(ctx, None, pid, &status_page_id).await?;
        }

        if order_is_unset(&create_by.data) {
            let mut scope = Map::new();
            scope.insert("statusPageId".to_string(), Value::String(status_page_id));
            if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
                scope.insert("projectId".to_string(), Value::String(pid));
            }
            let order = next_append_order(ctx, scope).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_status_page_group_aggregation(&update_by.data)?;
        let (_, new_parent_id) = read_consistent_relation_into(
            &mut update_by.data,
            "parentStatusPageGroupId",
            "parentStatusPageGroup",
            "Parent Group",
        )?;
        if let Some(ref parent_id) = new_parent_id {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("statusPageId".to_string(), Value::Bool(true));
            let rows = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            for row in rows {
                let row_id = row.get("_id").and_then(ou_db_pg::relation_id::read);
                let page_id = row
                    .get("statusPageId")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                if !page_id.is_empty() {
                    Self::assert_parent_valid(ctx, row_id.as_deref(), parent_id, &page_id).await?;
                }
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        _ctx: HookContext<'_>,
        delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if !delete_by.props.is_root && !delete_by.query.contains_key("_id") {
            return Err(DbError::BadData(
                "_id should be present when deleting status page group. Please try the delete with objectId"
                    .to_string(),
            ));
        }
        Ok(OnDelete::new(delete_by))
    }
}

// ============================================================================
// PrivateUserHooks for StatusPagePrivateUser, DashboardPrivateUser, FormPrivateUser
// (#14443 Finding 10)
// ============================================================================

pub const MINIMUM_PASSWORD_LENGTH: usize = 15;
pub const MAXIMUM_PASSWORD_LENGTH: usize = 100;
pub(super) const PRIVATE_USER_RESET_LINK_LIFETIME_DAYS: i64 = 1;

pub(super) fn is_valid_email_str(value: &str) -> bool {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > 254 || trimmed.chars().any(char::is_whitespace) {
        return false;
    }
    let Some((local, domain)) = trimmed.split_once('@') else {
        return false;
    };
    !local.is_empty()
        && !domain.is_empty()
        && !domain.contains('@')
        && domain.contains('.')
        && !domain.starts_with('.')
        && !domain.ends_with('.')
}

/// Normalizes `data["email"]` (plain string or `{ "_type": "Email", "value": ... }`) to
/// trimmed lowercase, rejecting malformed non-empty email strings.
pub fn normalize_private_user_email(data: &mut PgRow) -> Result<Option<String>, DbError> {
    let Some(val) = data.get("email") else {
        return Ok(None);
    };
    if val.is_null() {
        return Ok(None);
    }
    let Some(raw) = extract_str(Some(val)) else {
        return Err(DbError::BadData("Invalid email address.".to_string()));
    };
    let normalized = raw.trim().to_ascii_lowercase();
    if !is_valid_email_str(&normalized) {
        return Err(DbError::BadData("Invalid email address.".to_string()));
    }
    data.insert("email".to_string(), Value::String(normalized.clone()));
    Ok(Some(normalized))
}

pub(super) fn is_already_hashed_password(val: &Value) -> bool {
    match val {
        Value::String(s) => {
            s.starts_with("scrypt$") || (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        }
        Value::Object(obj) => {
            obj.get("isHashed").and_then(Value::as_bool) == Some(true)
                || obj
                    .get("value")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.starts_with("scrypt$"))
        }
        _ => false,
    }
}

pub(super) fn is_predictable_password(password: &str) -> bool {
    if password.trim().is_empty() {
        return true;
    }
    let lower = password.to_lowercase();
    let stripped: String = lower.chars().filter(|c| c.is_alphanumeric()).collect();
    let comparable = if stripped.is_empty() {
        lower
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect::<String>()
    } else {
        stripped
    };
    if comparable.is_empty() {
        return true;
    }
    // Check simple repeated unit pattern (`^(.{1,14})\1+$`).
    let chars: Vec<char> = comparable.chars().collect();
    for unit_len in 1..=14usize.min(chars.len() / 2) {
        if chars.len().is_multiple_of(unit_len)
            && chars
                .chunks(unit_len)
                .all(|chunk| chunk == &chars[..unit_len])
        {
            return true;
        }
    }
    let without_trailing_digits = comparable.trim_end_matches(|c: char| c.is_ascii_digit());
    const COMMON: &[&str] = &[
        "password",
        "oneuptime",
        "letmein",
        "iloveyou",
        "welcome",
        "admin",
        "changeme",
    ];
    if COMMON.contains(&without_trailing_digits) {
        return true;
    }
    const SEQUENCES: &[&str] = &[
        "0123456789",
        "abcdefghijklmnopqrstuvwxyz",
        "qwertyuiopasdfghjklzxcvbnm",
    ];
    for seq in SEQUENCES {
        let fwd = seq.repeat(10);
        let rev: String = seq.chars().rev().collect::<String>().repeat(10);
        if fwd.contains(&comparable) || rev.contains(&comparable) {
            return true;
        }
    }
    false
}

/// Validates a new plaintext password against Node's `NewPasswordRule` (`Types/Password.ts`).
/// Already-hashed values and absent/null passwords pass unchanged.
pub fn validate_new_password(value: Option<&Value>) -> Result<(), DbError> {
    let Some(val) = value else {
        return Ok(());
    };
    if val.is_null() || is_already_hashed_password(val) {
        return Ok(());
    }
    let raw = match val {
        Value::String(s) => s.as_str(),
        Value::Object(obj) => match obj.get("value").and_then(Value::as_str) {
            Some(s) => s,
            None => return Err(DbError::BadData("Password must be a string.".to_string())),
        },
        _ => return Err(DbError::BadData("Password must be a string.".to_string())),
    };
    if raw.is_empty() {
        return Ok(());
    }
    if raw.trim().is_empty() {
        return Err(DbError::BadData("Password cannot be blank.".to_string()));
    }
    let len = raw.chars().count();
    if len < MINIMUM_PASSWORD_LENGTH {
        return Err(DbError::BadData(format!(
            "Password must be at least {MINIMUM_PASSWORD_LENGTH} characters."
        )));
    }
    if len > MAXIMUM_PASSWORD_LENGTH {
        return Err(DbError::BadData(format!(
            "Password cannot be more than {MAXIMUM_PASSWORD_LENGTH} characters."
        )));
    }
    if is_predictable_password(raw) {
        return Err(DbError::BadData(
            "Choose a less predictable password. Try a few unrelated words.".to_string(),
        ));
    }
    Ok(())
}

/// Which private-user table [`PrivateUserHooks`] is attached to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PrivateUserTableKind {
    StatusPage,
    Dashboard,
    Form,
}

impl PrivateUserTableKind {
    pub(super) const fn parent_keys(self) -> (&'static str, &'static str, &'static str) {
        match self {
            Self::StatusPage => ("statusPageId", "statusPage", "Status Page"),
            Self::Dashboard => ("dashboardId", "dashboard", "Dashboard"),
            Self::Form => ("formId", "form", "Form"),
        }
    }

    pub(super) const fn parent_table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPage",
            Self::Dashboard => "Dashboard",
            Self::Form => "Form",
        }
    }

    pub(super) const fn session_table(self) -> &'static str {
        match self {
            Self::StatusPage => "StatusPagePrivateUserSession",
            Self::Dashboard => "DashboardPrivateUserSession",
            Self::Form => "FormPrivateUserSession",
        }
    }

    pub(super) const fn session_user_fk(self) -> &'static str {
        match self {
            Self::StatusPage => "statusPagePrivateUserId",
            Self::Dashboard => "dashboardPrivateUserId",
            Self::Form => "formPrivateUserId",
        }
    }

    pub(super) const fn has_password_column(self) -> bool {
        matches!(self, Self::Dashboard | Self::Form)
    }

    pub(super) const fn has_magic_link_columns(self) -> bool {
        matches!(self, Self::StatusPage)
    }

    /// The resource as the invitations name it.
    pub(super) const fn invited_to(self) -> PrivateUserResource {
        match self {
            Self::StatusPage => PrivateUserResource::StatusPage,
            Self::Dashboard => PrivateUserResource::Dashboard,
            Self::Form => PrivateUserResource::Form,
        }
    }

    pub(super) const fn already_invited_message(self) -> &'static str {
        match self {
            Self::StatusPage => "This user is already invited to this status page.",
            Self::Dashboard => "This person is already a private user of this dashboard.",
            Self::Form => "This person is already a private user of this form.",
        }
    }
}

#[derive(Debug, Clone)]
pub(super) struct PrivateUserUpdateCarry {
    pub(super) password_changed: bool,
}

/// Shared lifecycle hooks for `StatusPagePrivateUser`, `DashboardPrivateUser`, and
/// `FormPrivateUser` (`#14443 Finding 10`):
/// - Normalizes `email` to lowercase and rejects duplicate emails per parent resource.
/// - Enforces `NewPasswordRule` when a plaintext password is provided.
/// - Stamps `hasPassword` on `DashboardPrivateUser` / `FormPrivateUser`.
/// - On create success (when `!isSsoUser` and parent does not require SSO), generates a
///   CSPRNG invite/set-password token, hashes it with `legacy_hash_bare` (matching
///   `ou-auth::account_links::hash_link_token`), and persists `resetPasswordToken` &
///   `resetPasswordExpires` (+1 day).
/// - Clears reset/magic tokens when email or password changes, and revokes active
///   private sessions on password change or user deletion.
#[derive(Debug, Clone)]
pub struct PrivateUserHooks {
    pub(super) kind: PrivateUserTableKind,
    pub(super) invitations: PrivateUserInvitationsRelay,
}

impl PrivateUserHooks {
    pub fn new(kind: PrivateUserTableKind) -> Self {
        Self {
            kind,
            invitations: PrivateUserInvitationsRelay::default(),
        }
    }

    /// The same, the invitation a new private user is emailed counted and sent through
    /// `invitations` once the app fills it (`PrivateUserServiceBase`).
    pub fn with_invitations(mut self, invitations: PrivateUserInvitationsRelay) -> Self {
        self.invitations = invitations;
        self
    }

    /// The project and the single-sign-on rule of the resource `parent_id`, as the invitation
    /// reads them; `None` for a resource that is gone.
    pub(super) async fn invitation_resource(
        &self,
        ctx: HookContext<'_>,
        parent_id: &str,
    ) -> Result<Option<(String, bool)>, DbError> {
        let Some(parent_table) = find_table(self.kind.parent_table()) else {
            return Ok(None);
        };
        let mut query = Map::new();
        query.insert("_id".to_string(), Value::String(parent_id.to_string()));
        let mut select = Map::new();
        select.insert("projectId".to_string(), Value::Bool(true));
        select.insert("requireSsoForLogin".to_string(), Value::Bool(true));
        let row = ctx
            .service
            .find_by(
                parent_table,
                query,
                Some(&select),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await?
            .rows
            .into_iter()
            .next();
        Ok(row.and_then(|row| {
            let project_id = row.get("projectId").and_then(ou_db_pg::relation_id::read)?;
            let require_sso = row
                .get("requireSsoForLogin")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            Some((project_id, require_sso))
        }))
    }

    pub(super) async fn revoke_sessions_for_users(
        &self,
        ctx: HookContext<'_>,
        user_ids: &[Uuid],
        reason: &str,
    ) -> Result<(), DbError> {
        if user_ids.is_empty() {
            return Ok(());
        }
        let Some(session_table) = find_table(self.kind.session_table()) else {
            return Ok(());
        };
        let now_iso = Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true);
        for user_id in user_ids {
            let mut q = Map::new();
            q.insert(
                self.kind.session_user_fk().to_string(),
                Value::String(user_id.to_string()),
            );
            q.insert("isRevoked".to_string(), Value::Bool(false));
            let mut upd = PgRow::new();
            upd.insert("isRevoked".to_string(), Value::Bool(true));
            upd.insert("revokedAt".to_string(), Value::String(now_iso.clone()));
            upd.insert(
                "revokedReason".to_string(),
                Value::String(reason.to_string()),
            );
            // With the session table's own hooks: the audit log says how each ended.
            ctx.service
                .update_by(
                    session_table,
                    UpdateBy::new(q, upd, InteractionProps::root()),
                )
                .await?;
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for PrivateUserHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let email = normalize_private_user_email(&mut create_by.data)?;
        validate_new_password(create_by.data.get("password"))?;

        let (id_key, rel_key, label) = self.kind.parent_keys();
        let (_, parent_id) =
            read_consistent_relation_into(&mut create_by.data, id_key, rel_key, label)?;

        if let (Some(email_norm), Some(pid)) = (email, parent_id) {
            let mut q = Map::new();
            q.insert(id_key.to_string(), Value::String(pid));
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert("email".to_string(), Value::Bool(true));
            let existing = ctx
                .service
                .find_by(
                    ctx.table,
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
            if existing.iter().any(|row| {
                extract_str(row.get("email"))
                    .is_some_and(|e| e.trim().eq_ignore_ascii_case(&email_norm))
            }) {
                return Err(DbError::BadData(
                    self.kind.already_invited_message().to_string(),
                ));
            }
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        if self.kind.has_password_column() {
            let has_pw = !is_missing_str(on_create.create_by.data.get("password"));
            on_create
                .create_by
                .data
                .insert("hasPassword".to_string(), Value::Bool(has_pw));
        }

        // The invitation the create emails, counted in the resource's project before anything
        // is written (`assertTeamMaySend`, #10179): none for a user single sign-on adds, or of a
        // resource that takes only single sign-on.
        let Some(invitations) = self.invitations.get() else {
            return Ok(());
        };
        let data = &on_create.create_by.data;
        let is_sso = data
            .get("isSsoUser")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let email = extract_str(data.get("email")).map(|email| email.trim().to_string());
        let (id_key, _, _) = self.kind.parent_keys();
        let parent_id = data.get(id_key).and_then(ou_db_pg::relation_id::read);
        let (Some(email), Some(parent_id), false) = (email, parent_id, is_sso) else {
            return Ok(());
        };
        if email.is_empty() {
            return Ok(());
        }
        let Some((project_id, false)) = self.invitation_resource(ctx, &parent_id).await? else {
            return Ok(());
        };
        let decision = invitations
            .decide(self.kind.invited_to(), &project_id, &parent_id, &email)
            .await?;
        on_create.carry_forward = CarryForward::new(InvitationCarry {
            decision: Some(decision),
            resource_id: parent_id,
            is_sending: false,
        });
        Ok(())
    }

    async fn on_create_error(
        &self,
        _ctx: HookContext<'_>,
        _error: &DbError,
        on_create: Option<&mut OnCreate>,
        _statement: FailedStatement,
    ) {
        // A create that failed before its invitation went out gives its count back.
        let Some(on_create) = on_create else {
            return;
        };
        let Some(carry) = on_create.carry_forward.take::<InvitationCarry>() else {
            return;
        };
        if carry.is_sending {
            return;
        }
        if let (Some(InvitationDecision::Send(count)), Some(invitations)) =
            (carry.decision, self.invitations.get())
        {
            invitations
                .give_back(self.kind.invited_to(), &carry.resource_id, count)
                .await;
        }
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        mut created: PgRow,
    ) -> Result<PgRow, DbError> {
        // From here on the invitation may have gone out (`onCreateError`).
        let mut sends_invitation = false;
        if let Some(carry) = on_create.carry_forward.get_mut::<InvitationCarry>() {
            carry.is_sending = true;
            match carry.decision {
                // Emailed for this status page within the window (#10259): the user is kept,
                // with no link minted and no invitation sent.
                Some(InvitationDecision::AlreadySent) => return Ok(created),
                Some(InvitationDecision::Send(_)) => sends_invitation = true,
                None => {}
            }
        }
        let is_sso = created
            .get("isSsoUser")
            .and_then(Value::as_bool)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("isSsoUser")
                    .and_then(Value::as_bool)
            })
            .unwrap_or(false);
        if is_sso {
            return Ok(created);
        }
        let Some(user_id) = created.get("_id").and_then(ou_db_pg::relation_id::read) else {
            return Ok(created);
        };
        let (id_key, _, _) = self.kind.parent_keys();
        let Some(parent_id) = created
            .get(id_key)
            .and_then(ou_db_pg::relation_id::read)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get(id_key)
                    .and_then(ou_db_pg::relation_id::read)
            })
        else {
            return Ok(created);
        };

        // Only mint an invite/set-password token when the parent resource allows password login.
        let mut require_sso = false;
        if let Some(parent_table) = find_table(self.kind.parent_table()) {
            let mut pq = Map::new();
            pq.insert("_id".to_string(), Value::String(parent_id.clone()));
            let mut psel = Map::new();
            psel.insert("requireSsoForLogin".to_string(), Value::Bool(true));
            if let Some(parent_row) = ctx
                .service
                .find_by(
                    parent_table,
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
                require_sso = parent_row
                    .get("requireSsoForLogin")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
            }
        }
        if require_sso {
            return Ok(created);
        }

        // Only mint a fresh invite token if the create did not already supply one.
        if is_missing_str(created.get("resetPasswordToken"))
            && is_missing_str(on_create.create_by.data.get("resetPasswordToken"))
        {
            let raw_token = Uuid::new_v4().to_string();
            let token_hash = legacy_hash_bare(&raw_token, ctx.service.encryption_secret());
            let expires_iso = (Utc::now()
                + ChronoDuration::days(PRIVATE_USER_RESET_LINK_LIFETIME_DAYS))
            .to_rfc3339_opts(SecondsFormat::Millis, true);

            let mut uq = Map::new();
            uq.insert("_id".to_string(), Value::String(user_id));
            let mut upd = PgRow::new();
            upd.insert(
                "resetPasswordToken".to_string(),
                Value::String(token_hash.clone()),
            );
            upd.insert(
                "resetPasswordExpires".to_string(),
                Value::String(expires_iso.clone()),
            );
            if ctx
                .service
                .update_by(
                    ctx.table,
                    UpdateBy::new(uq, upd, InteractionProps::root_no_hooks()),
                )
                .await
                .is_ok()
            {
                created.insert("resetPasswordToken".to_string(), Value::String(token_hash));
                created.insert(
                    "resetPasswordExpires".to_string(),
                    Value::String(expires_iso),
                );
                // The invitation, with the link's token, which only the email ever holds.
                let email = extract_str(created.get("email"))
                    .or_else(|| extract_str(on_create.create_by.data.get("email")))
                    .map(|email| email.trim().to_string());
                if let (true, Some(invitations), Some(email)) =
                    (sends_invitation, self.invitations.get(), email)
                {
                    let invitations = Arc::clone(invitations);
                    let invitation = PrivateUserInvitation {
                        kind: self.kind.invited_to(),
                        resource_id: parent_id.clone(),
                        email,
                        token: raw_token,
                    };
                    tokio::spawn(async move { invitations.send(invitation).await });
                }
            }
        }

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let new_email = normalize_private_user_email(&mut update_by.data)?;
        validate_new_password(update_by.data.get("password"))?;
        let password_changed = !is_missing_str(update_by.data.get("password"));

        let (id_key, _, _) = self.kind.parent_keys();
        if let Some(ref email_norm) = new_email {
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert(id_key.to_string(), Value::Bool(true));
            sel.insert("email".to_string(), Value::Bool(true));
            let targets = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&sel),
                    None,
                    0,
                    LIMIT_PER_PROJECT,
                    &InteractionProps::root_no_hooks(),
                    false,
                )
                .await?
                .rows;
            let mut email_actually_changed = false;
            for target in targets {
                let target_id = target
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let prev_email = extract_str(target.get("email"));
                if prev_email
                    .as_deref()
                    .is_none_or(|e| !e.trim().eq_ignore_ascii_case(email_norm))
                {
                    email_actually_changed = true;
                }
                if let Some(parent_id) = target.get(id_key).and_then(ou_db_pg::relation_id::read) {
                    let mut dup_q = Map::new();
                    dup_q.insert(id_key.to_string(), Value::String(parent_id));
                    let mut dup_sel = Map::new();
                    dup_sel.insert("_id".to_string(), Value::Bool(true));
                    dup_sel.insert("email".to_string(), Value::Bool(true));
                    let peers = ctx
                        .service
                        .find_by(
                            ctx.table,
                            dup_q,
                            Some(&dup_sel),
                            None,
                            0,
                            LIMIT_PER_PROJECT,
                            &InteractionProps::root_no_hooks(),
                            false,
                        )
                        .await?
                        .rows;
                    if peers.iter().any(|p| {
                        p.get("_id")
                            .and_then(ou_db_pg::relation_id::read)
                            .is_some_and(|pid| !pid.eq_ignore_ascii_case(&target_id))
                            && extract_str(p.get("email"))
                                .is_some_and(|e| e.trim().eq_ignore_ascii_case(email_norm))
                    }) {
                        return Err(DbError::BadData(
                            self.kind.already_invited_message().to_string(),
                        ));
                    }
                }
            }
            if email_actually_changed {
                update_by
                    .data
                    .insert("resetPasswordToken".to_string(), Value::Null);
                update_by
                    .data
                    .insert("resetPasswordExpires".to_string(), Value::Null);
                if self.kind.has_magic_link_columns() {
                    update_by
                        .data
                        .insert("magicLinkToken".to_string(), Value::Null);
                    update_by
                        .data
                        .insert("magicLinkExpires".to_string(), Value::Null);
                }
            }
        }

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PrivateUserUpdateCarry { password_changed }),
        ))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if !is_missing_str(update_by.data.get("password")) {
            update_by
                .data
                .insert("resetPasswordToken".to_string(), Value::Null);
            update_by
                .data
                .insert("resetPasswordExpires".to_string(), Value::Null);
            if self.kind.has_magic_link_columns() {
                update_by
                    .data
                    .insert("magicLinkToken".to_string(), Value::Null);
                update_by
                    .data
                    .insert("magicLinkExpires".to_string(), Value::Null);
            }
            if self.kind.has_password_column() {
                update_by
                    .data
                    .insert("hasPassword".to_string(), Value::Bool(true));
            }
        }
        Ok(())
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let password_changed = on_update
            .carry_forward
            .take::<PrivateUserUpdateCarry>()
            .is_some_and(|c| c.password_changed);
        if password_changed {
            self.revoke_sessions_for_users(ctx, updated_ids, "Password changed")
                .await?;
        }
        Ok(())
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        _on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.revoke_sessions_for_users(ctx, deleted_ids, "User deleted")
            .await?;
        Ok(())
    }
}
