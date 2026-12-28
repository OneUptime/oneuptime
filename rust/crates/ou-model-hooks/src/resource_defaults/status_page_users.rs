//! StatusPageResourceHooks, StatusPageGroupHooks, and PrivateUserHooks.

use super::*;
use crate::private_user_invitations::{address_changer, PrivateUserAddressChange};

// ============================================================================
// Shared relation-key helper & StatusPageResourceHooks (#14443 Finding 9)
// ============================================================================

/// Reads a reference under both of its names, the id column (`id_key`) and the relation
/// (`rel_key`), and leaves its id in the id column: whether the write says anything of it, and
/// the id it names. Two names that disagree are refused (`RelationIdUtil.readConsistent`).
pub(super) fn read_consistent_relation_into(
    data: &mut PgRow,
    id_key: &str,
    rel_key: &str,
    label: &str,
) -> Result<(bool, Option<String>), DbError> {
    let keys = [id_key, rel_key];
    let touched = relation_id::is_present(data, &keys);
    let id = relation_id::read_consistent(data, &keys, label)?;
    if let Some(id) = &id {
        data.insert(id_key.to_string(), Value::String(id.clone()));
    }
    Ok((touched, id))
}

pub const STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE: &str =
    "A status page resource shows a monitor or a monitor group, not both. Send one of them.";
pub const STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this one has neither. Send the monitor or the monitor group it shows.";
pub const STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE: &str =
    "A status page resource needs a monitor or a monitor group to show, and this change leaves it with neither. Send the monitor or the monitor group it shows in the same change.";

/// What a status page resource shows: a monitor, or a monitor group.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) enum ResourceTarget {
    Monitor(String),
    MonitorGroup(String),
}

impl ResourceTarget {
    /// The one thing `data` says the resource shows, kept in its id column: `None` when it
    /// names neither. A write that names both is refused.
    pub(super) fn read(data: &mut PgRow) -> Result<Option<Self>, DbError> {
        let (_, monitor) = read_consistent_relation_into(data, "monitorId", "monitor", "Monitor")?;
        let (_, monitor_group) =
            read_consistent_relation_into(data, "monitorGroupId", "monitorGroup", "Monitor Group")?;
        match (monitor, monitor_group) {
            (Some(_), Some(_)) => Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_BOTH_TARGETS_MESSAGE.to_string(),
            )),
            (Some(monitor), None) => Ok(Some(Self::Monitor(monitor))),
            (None, monitor_group) => Ok(monitor_group.map(Self::MonitorGroup)),
        }
    }

    /// The column that names it, the names of the other kind's column and its id.
    fn columns(&self) -> (&'static str, [&'static str; 2], &str) {
        match self {
            Self::Monitor(id) => ("monitorId", MONITOR_GROUP_KEYS, id),
            Self::MonitorGroup(id) => ("monitorGroupId", MONITOR_KEYS, id),
        }
    }

    /// Whether `row` shows it already, in whatever case its id was sent.
    fn is_shown_by(&self, row: &PgRow) -> bool {
        let (column, _, id) = self.columns();
        text_of_id(row, column).is_some_and(|stored| stored.eq_ignore_ascii_case(id.trim()))
    }

    /// Why the page of the resource, which shows it already, does not show it again.
    pub(super) fn shown_already(&self) -> DbError {
        let thing = match self {
            Self::Monitor(_) => "monitor",
            Self::MonitorGroup(_) => "monitor group",
        };
        DbError::BadData(format!(
            "This {thing} is already added to this status page. A {thing} can only be added once so it is not shown twice to your customers."
        ))
    }

    /// Whether another resource of the page shows it (`isResourceAlreadyOnStatusPage`): any
    /// but the one with the id `except`, in the page's own project.
    async fn is_on_page(
        &self,
        ctx: HookContext<'_>,
        page: &ResourcePage,
        except: Option<&str>,
    ) -> Result<bool, DbError> {
        let (column, _, id) = self.columns();
        let mut query = object_of([
            ("statusPageId", json!(page.status_page_id)),
            ("projectId", json!(page.project_id)),
            (column, json!(id)),
        ]);
        if let Some(except) = except {
            query.insert(
                "_id".to_string(),
                json!({ "_type": "NotEqual", "value": except }),
            );
        }
        let shown = ctx
            .service
            .find_by(
                ctx.table,
                query,
                Some(&object_of([("_id", json!(true))])),
                None,
                0,
                1,
                &root_props(),
                false,
            )
            .await?;
        Ok(!shown.rows.is_empty())
    }
}

/// The status page a resource is on, and its project.
struct ResourcePage {
    status_page_id: String,
    project_id: String,
}

const MONITOR_KEYS: [&str; 2] = ["monitorId", "monitor"];
const MONITOR_GROUP_KEYS: [&str; 2] = ["monitorGroupId", "monitorGroup"];

/// A JSON object of `entries`: a query, a select.
pub(super) fn object_of<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_string(), value))
        .collect()
}

/// The id `row` holds in `column`.
fn text_of_id(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(relation_id::read)
}

/// `StatusPageResource` hooks (`StatusPageResourceService`): a resource shows a monitor or a
/// monitor group, one of them and never both; a status page shows each once; a resource made
/// without a number goes after the others of its list; and a person deletes one at a time.
///
/// An update is judged for every resource it writes, and writes only the ones judged.
#[derive(Debug, Clone, Copy, Default)]
pub struct StatusPageResourceHooks;

impl StatusPageResourceHooks {
    /// Refuses an update that clears what a resource shows and names nothing in its place: a
    /// monitor's row holds no group, so clearing its monitor leaves it showing nothing, while
    /// clearing the group it never had changes nothing. Only the rows say which.
    async fn check_target_is_not_cleared(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        // What the reference the write leaves alone still holds.
        let left_showing = if relation_id::is_present(&update_by.data, &MONITOR_KEYS) {
            "monitorGroupId"
        } else if relation_id::is_present(&update_by.data, &MONITOR_GROUP_KEYS) {
            "monitorId"
        } else {
            return Ok(());
        };
        let select = object_of([("_id", json!(true)), (left_showing, json!(true))]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &select)
            .await?;
        if rows
            .iter()
            .all(|row| text_of_id(row, left_showing).is_some())
        {
            return Ok(());
        }
        Err(DbError::BadData(
            STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE.to_string(),
        ))
    }

    /// Refuses an update that points a resource at something its page shows already.
    async fn check_target_is_not_on_its_page(
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
        target: &ResourceTarget,
    ) -> Result<(), DbError> {
        let select = [
            "_id",
            "statusPageId",
            "projectId",
            "monitorId",
            "monitorGroupId",
        ]
        .map(|column| (column, json!(true)));
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, update_by, &object_of(select))
            .await?;
        // One update that points two resources of a page at one thing shows it twice.
        let mut pages_given_it = HashSet::new();
        for row in &rows {
            // The dashboard's form sends the monitor back on every save. A resource that shows
            // it already is saved as it is, also on a page that shows it twice from before
            // that was refused.
            if target.is_shown_by(row) {
                continue;
            }
            let (Some(status_page_id), Some(project_id)) = (
                text_of_id(row, "statusPageId"),
                text_of_id(row, "projectId"),
            ) else {
                continue;
            };
            let is_second_of_its_page = !pages_given_it.insert(status_page_id.to_lowercase());
            let page = ResourcePage {
                status_page_id,
                project_id,
            };
            let id = text_of_id(row, "_id");
            if is_second_of_its_page || target.is_on_page(ctx, &page, id.as_deref()).await? {
                return Err(target.shown_already());
            }
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for StatusPageResourceHooks {
    /// What a resource shows is the write's own shape: checked before any record is looked up,
    /// whoever sends it.
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        match ResourceTarget::read(&mut create_by.data)? {
            Some(_) => Ok(()),
            None => Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_NO_TARGET_MESSAGE.to_string(),
            )),
        }
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        let target = ResourceTarget::read(&mut update_by.data)?;
        if target.is_none()
            && relation_id::is_present(&update_by.data, &MONITOR_KEYS)
            && relation_id::is_present(&update_by.data, &MONITOR_GROUP_KEYS)
        {
            return Err(DbError::BadData(
                STATUS_PAGE_RESOURCE_TARGET_CLEARED_MESSAGE.to_string(),
            ));
        }
        Ok(())
    }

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
                "Pick the status page to add this resource to.".to_string(),
            ));
        };
        let (_, group_id) = read_consistent_relation_into(
            &mut create_by.data,
            "statusPageGroupId",
            "statusPageGroup",
            "Status Page Group",
        )?;
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "The status page resource has no project.".to_string(),
            ));
        };
        let page = ResourcePage {
            status_page_id,
            project_id,
        };
        if let Some(target) = ResourceTarget::read(&mut create_by.data)? {
            if target.is_on_page(ctx, &page, None).await? {
                return Err(target.shown_already());
            }
        }

        if order_is_unset(&create_by.data) {
            // Node's getOrderList: a resource in no group goes after the page's other
            // resources in no group, not after every resource of the page.
            let group = group_id.map_or_else(|| json!({ "_type": "IsNull" }), Value::String);
            let list = object_of([
                ("statusPageId", json!(page.status_page_id)),
                ("statusPageGroupId", group),
                ("projectId", json!(page.project_id)),
            ]);
            let order = next_append_order(ctx, list).await?;
            create_by.data.insert("order".to_string(), json!(order));
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let Some(target) = ResourceTarget::read(&mut update_by.data)? else {
            Self::check_target_is_not_cleared(ctx, &mut update_by).await?;
            return Ok(OnUpdate::new(update_by));
        };
        // A resource pointed at a monitor shows it instead of the monitor group it showed, and
        // the other way round. A write that names the other one, to clear it, says so itself.
        let (_, other_keys, _) = target.columns();
        if !relation_id::is_present(&update_by.data, &other_keys) {
            relation_id::stamp(&mut update_by.data, &other_keys, None);
        }
        Self::check_target_is_not_on_its_page(ctx, &mut update_by, &target).await?;
        Ok(OnUpdate::new(update_by))
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let refusals = DeleteOfOne {
            without_id: "Name the status page resource to delete by its ID.",
            of_several: "Delete one status page resource at a time.",
        };
        refusals.check(ctx, &mut delete_by).await?;
        Ok(OnDelete::new(delete_by))
    }
}

/// What a delete anyone but OneUptime makes is refused with, on a table whose rows are deleted
/// one at a time.
struct DeleteOfOne {
    without_id: &'static str,
    of_several: &'static str,
}

impl DeleteOfOne {
    /// Holds the delete to the one row it removes.
    async fn check(self, ctx: HookContext<'_>, delete_by: &mut DeleteBy) -> Result<(), DbError> {
        if delete_by.props.is_root {
            return Ok(());
        }
        if js::is_falsy(delete_by.query.get("_id")) {
            return Err(DbError::BadData(self.without_id.to_string()));
        }
        let select = object_of([("_id", json!(true))]);
        let found = ctx
            .service
            .find_one_row_and_hold_delete_to_it(ctx.table, delete_by, &select)
            .await?;
        if found.writes_more {
            return Err(DbError::BadData(self.of_several.to_string()));
        }
        Ok(())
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
/// - Appends `order` on create, and has a person delete one group at a time.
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

        let (_, parent_id) = read_consistent_relation_into(
            &mut create_by.data,
            "parentStatusPageGroupId",
            "parentStatusPageGroup",
            "Parent Group",
        )?;
        if let Some(parent_id) = &parent_id {
            Self::assert_parent_valid(ctx, None, parent_id, &status_page_id).await?;
        }

        validate_status_page_group_aggregation(&create_by.data)?;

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
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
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
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let refusals = DeleteOfOne {
            without_id: "_id should be present when deleting status page group. Please try the delete with objectId",
            of_several: "Delete one status page group at a time.",
        };
        refusals.check(ctx, &mut delete_by).await?;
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
/// Non-root writes always treat supplied strings and `HashedString` envelopes as plaintext so
/// caller-supplied `isHashed` flags, 64-char hex strings, or `scrypt$` prefixes cannot bypass
/// strength validation. Root writes may pass pre-hashed password digests unchanged.
pub fn validate_new_password_for(value: Option<&Value>, is_root: bool) -> Result<(), DbError> {
    let Some(val) = value else {
        return Ok(());
    };
    if val.is_null() || (is_root && is_already_hashed_password(val)) {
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

/// Validates a new caller-supplied plaintext password against Node's `NewPasswordRule`.
pub fn validate_new_password(value: Option<&Value>) -> Result<(), DbError> {
    validate_new_password_for(value, false)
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
    /// The private users of status pages whose address the write changes, each told at the old one
    /// once it is written: those whom no job of the write tells.
    pub(super) address_changes: Vec<PrivateUserAddressChange>,
}

/// Advisory-locked transactional uniqueness check for `(parentId, email)` on
/// `StatusPagePrivateUser`, `DashboardPrivateUser`, and `FormPrivateUser` (#21704).
#[derive(Debug)]
struct UniquePrivateUserLimit {
    table_name: &'static str,
    parent_col: &'static str,
    parent_id: Uuid,
    email_norm: String,
    refusal: &'static str,
    lock_key: String,
}

impl UniquePrivateUserLimit {
    fn new(
        table_name: &'static str,
        parent_col: &'static str,
        parent_id: Uuid,
        email_norm: String,
        refusal: &'static str,
    ) -> Self {
        let lock_key = format!("private-user:{table_name}:{parent_id}:{email_norm}");
        Self {
            table_name,
            parent_col,
            parent_id,
            email_norm,
            refusal,
            lock_key,
        }
    }
}

#[async_trait]
impl ou_db_pg::hooks::create_limit::CreateLimit for UniquePrivateUserLimit {
    fn lock_key(&self) -> &str {
        &self.lock_key
    }

    async fn check(&self, connection: &mut sqlx::PgConnection) -> Result<(), DbError> {
        let sql = format!(
            r#"SELECT 1 FROM "{}"
               WHERE "{}" = $1
                 AND LOWER(BTRIM("email"::text)) = $2
                 AND "deletedAt" IS NULL
               LIMIT 1"#,
            self.table_name, self.parent_col
        );
        let exists: Option<i32> = sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
            .bind(self.parent_id)
            .bind(&self.email_norm)
            .fetch_optional(connection)
            .await
            .map_err(|e| DbError::Database(e.to_string()))?;
        if exists.is_some() {
            return Err(DbError::BadData(self.refusal.to_string()));
        }
        Ok(())
    }
}

/// Shared lifecycle hooks for `StatusPagePrivateUser`, `DashboardPrivateUser`, and
/// `FormPrivateUser` (`#14443 Finding 10`):
/// - Normalizes `email` to lowercase and rejects duplicate emails per parent resource.
/// - Enforces `NewPasswordRule` when a plaintext password is provided.
/// - Stamps `hasPassword` on `DashboardPrivateUser` / `FormPrivateUser`.
/// - On create (when `!isSsoUser` and parent does not require SSO), generates a
///   CSPRNG invite/set-password token, hashes it with `legacy_hash_bare` (matching
///   `ou-auth::account_links::hash_link_token`), and writes the user with it as
///   `resetPasswordToken` & `resetPasswordExpires` (+1 day), together with the job that emails
///   the invitation.
/// - Clears reset/magic tokens when email or password changes, and revokes active
///   private sessions on password change or user deletion.
/// - Tells a status page's private user, at the address they had, that it was changed (#10156).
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

    /// The language the status page `page_id` names, if any. When it cannot be read, its emails
    /// are written in English rather than not at all.
    async fn page_language(&self, ctx: HookContext<'_>, page_id: &str) -> Option<String> {
        let read = ctx
            .service
            .find_by(
                find_table("StatusPage")?,
                object_of([("_id", json!(page_id))]),
                Some(&object_of([("defaultLanguage", json!(true))])),
                None,
                0,
                1,
                &InteractionProps::root_no_hooks(),
                false,
            )
            .await;
        match read {
            Ok(found) => extract_str(found.rows.first()?.get("defaultLanguage")),
            Err(error) => {
                tracing::warn!(status_page_id = page_id, %error, "A status page's language could not be read.");
                None
            }
        }
    }

    /// Has the job that tells each private user in `changes`, at the address they had, that it was
    /// changed go with the write of the change. Answers those that no job tells.
    async fn owe_previous_addresses(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
        changes: Vec<PrivateUserAddressChange>,
    ) -> Result<Vec<PrivateUserAddressChange>, DbError> {
        let mut told_later = Vec::new();
        let Some(invitations) = self.invitations.get() else {
            return Ok(told_later);
        };
        for mut change in changes {
            change.language = self.page_language(ctx, &change.status_page_id).await;
            let job = invitations.job_of_address_change(&change).await?;
            match (Uuid::parse_str(change.private_user_id.trim()), job) {
                (Ok(user), Some(job)) => {
                    update_by.jobs.insert(user, job);
                }
                _ => told_later.push(change),
            }
        }
        Ok(told_later)
    }

    /// Tells each private user whose address a write of `updated_ids` changed, at the address they
    /// had, where no job does. The write does not wait for the emails.
    fn tell_previous_addresses(
        &self,
        changes: Vec<PrivateUserAddressChange>,
        updated_ids: &[Uuid],
    ) {
        let Some(invitations) = self.invitations.get() else {
            return;
        };
        for change in changes {
            let id = Uuid::parse_str(change.private_user_id.trim());
            if !id.is_ok_and(|id| updated_ids.contains(&id)) {
                continue;
            }
            let invitations = Arc::clone(invitations);
            tokio::spawn(async move { invitations.tell_previous_address(change).await });
        }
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
        validate_new_password_for(create_by.data.get("password"), create_by.props.is_root)?;

        let (id_key, rel_key, label) = self.kind.parent_keys();
        let (_, parent_id) =
            read_consistent_relation_into(&mut create_by.data, id_key, rel_key, label)?;

        if let (Some(email_norm), Some(pid)) = (email, parent_id) {
            let mut q = Map::new();
            q.insert(id_key.to_string(), Value::String(pid.clone()));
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
            if let Ok(parent_uuid) = Uuid::parse_str(pid.trim()) {
                create_by.limits.push(Arc::new(UniquePrivateUserLimit::new(
                    ctx.table.table_name,
                    id_key,
                    parent_uuid,
                    email_norm,
                    self.kind.already_invited_message(),
                )));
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

        // The link that sets their first password, and the invitation that emails it, counted in
        // the resource's project before anything is written (`assertTeamMaySend`, #10179): none
        // for a user single sign-on adds, or of a resource that takes only single sign-on.
        let data = &on_create.create_by.data;
        let is_sso = data
            .get("isSsoUser")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let email = extract_str(data.get("email")).map(|email| email.trim().to_string());
        let has_link = !is_missing_str(data.get("resetPasswordToken"));
        let (id_key, _, _) = self.kind.parent_keys();
        let parent_id = data.get(id_key).and_then(ou_db_pg::relation_id::read);
        let (Some(parent_id), false) = (parent_id, is_sso) else {
            return Ok(());
        };
        let Some((project_id, false)) = self.invitation_resource(ctx, &parent_id).await? else {
            return Ok(());
        };
        let email = email.filter(|email| !email.is_empty());
        let invited = self.invitations.get().zip(email);
        if let Some((invitations, email)) = &invited {
            let decision = invitations
                .decide(self.kind.invited_to(), &project_id, &parent_id, email)
                .await?;
            // Emailed for this status page within the window (#10259): the user is kept, with no
            // link minted and no invitation sent.
            let is_sent_already = matches!(decision, InvitationDecision::AlreadySent);
            on_create.carry_forward = CarryForward::new(InvitationCarry {
                decision: Some(decision),
                resource_id: parent_id.clone(),
                is_sending: false,
                unsent: None,
            });
            if is_sent_already {
                return Ok(());
            }
        }
        // Only mint a fresh token if the create did not already supply one.
        if has_link {
            return Ok(());
        }
        let token = Uuid::new_v4().to_string();
        let token_hash = legacy_hash_bare(&token, ctx.service.encryption_secret());
        let expires = (Utc::now() + ChronoDuration::days(PRIVATE_USER_RESET_LINK_LIFETIME_DAYS))
            .to_rfc3339_opts(SecondsFormat::Millis, true);
        on_create.create_by.data.extend([
            ("resetPasswordToken".to_string(), Value::String(token_hash)),
            ("resetPasswordExpires".to_string(), Value::String(expires)),
        ]);
        let Some((invitations, email)) = invited else {
            return Ok(());
        };
        // The token itself is only ever in the email.
        let invitation = PrivateUserInvitation {
            kind: self.kind.invited_to(),
            resource_id: parent_id,
            email,
            token,
        };
        on_create.job = invitations.job_of(&invitation).await?;
        if on_create.job.is_none() {
            if let Some(carry) = on_create.carry_forward.get_mut::<InvitationCarry>() {
                carry.unsent = Some(invitation);
            }
        }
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
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(carry) = on_create.carry_forward.get_mut::<InvitationCarry>() {
            // From here on the invitation may have gone out (`onCreateError`).
            carry.is_sending = true;
            if let (Some(invitation), Some(invitations)) =
                (carry.unsent.take(), self.invitations.get())
            {
                let invitations = Arc::clone(invitations);
                ou_runtime::requests::spawn(async move { invitations.send(invitation).await });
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
        validate_new_password_for(update_by.data.get("password"), update_by.props.is_root)?;
        let password_changed = !is_missing_str(update_by.data.get("password"));

        let (id_key, _, _) = self.kind.parent_keys();
        let mut address_changes = Vec::new();
        if let Some(ref email_norm) = new_email {
            let changed_by = address_changer(&update_by);
            let mut sel = Map::new();
            sel.insert("_id".to_string(), Value::Bool(true));
            sel.insert(id_key.to_string(), Value::Bool(true));
            sel.insert("email".to_string(), Value::Bool(true));
            let targets = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
                .await?;
            let mut email_actually_changed = false;
            for target in targets {
                let target_id = target
                    .get("_id")
                    .and_then(ou_db_pg::relation_id::read)
                    .unwrap_or_default();
                let prev_email = extract_str(target.get("email"));
                let parent_id = target.get(id_key).and_then(ou_db_pg::relation_id::read);
                if prev_email
                    .as_deref()
                    .is_none_or(|e| !e.trim().eq_ignore_ascii_case(email_norm))
                {
                    email_actually_changed = true;
                    if let (PrivateUserTableKind::StatusPage, Some(previous_email), Some(page_id)) =
                        (self.kind, prev_email, &parent_id)
                    {
                        address_changes.push(PrivateUserAddressChange {
                            private_user_id: target_id.clone(),
                            status_page_id: page_id.clone(),
                            language: None,
                            previous_email,
                            new_email: email_norm.clone(),
                            changed_by,
                        });
                    }
                }
                if let Some(parent_id) = parent_id {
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
                    .server_set_columns
                    .insert("resetPasswordToken".to_string(), Value::Null);
                update_by
                    .server_set_columns
                    .insert("resetPasswordExpires".to_string(), Value::Null);
                if self.kind.has_magic_link_columns() {
                    update_by
                        .server_set_columns
                        .insert("magicLinkToken".to_string(), Value::Null);
                    update_by
                        .server_set_columns
                        .insert("magicLinkExpires".to_string(), Value::Null);
                }
            }
        }

        let address_changes = self
            .owe_previous_addresses(ctx, &mut update_by, address_changes)
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(PrivateUserUpdateCarry {
                password_changed,
                address_changes,
            }),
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
        let Some(carry) = on_update.carry_forward.take::<PrivateUserUpdateCarry>() else {
            return Ok(());
        };
        self.tell_previous_addresses(carry.address_changes, updated_ids);
        if carry.password_changed {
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
