//! Numbered-list order hooks, IncidentCustomFieldHooks, WorkspaceNotificationRuleHooks, and CustomDomainHooks.

use super::status_page_reports::{
    add_report_columns_to_create, add_report_columns_to_update,
    check_sms_is_on_where_visitors_subscribe_by_it, write_report_columns_of_pages,
    ReportColumnsOfPages,
};
use super::workspace_rule_updates::{
    check_updates_to_post, keep_updates_left_out, start_on_key_updates,
};
use super::*;
use crate::common::{row_after, select_of};
use crate::workspace_conditions::{check_conditions, check_filter_condition};
use crate::workspace_destinations::destination_problem;
use ou_db_pg::key_from_name::{second_custom_field_keys, CUSTOM_FIELD_KEY};
use ou_db_pg::workspace_messaging::WorkspaceType;
use ou_db_pg::PgService;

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

// ============================================================================
// IncidentCustomFieldHooks
// ============================================================================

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

        // The keys that a template finds another field by.
        let mut taken: HashSet<String> = HashSet::new();
        if let Some(pid) = project_id_of(&create_by.data, &create_by.props) {
            let mut q = Map::new();
            q.insert("projectId".to_string(), Value::String(pid));
            let mut select = Map::new();
            select.insert("name".to_string(), Value::Bool(true));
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
            let fields = rows.iter().filter_map(|row| {
                let key = row.get("variableKey").and_then(Value::as_str)?;
                let name = row.get("name").and_then(Value::as_str);
                (!key.is_empty()).then_some((name.unwrap_or_default(), key))
            });
            taken.extend(fields.clone().map(|(_, key)| key.to_string()));
            taken.extend(second_custom_field_keys(fields).into_values());
        }

        let key = CUSTOM_FIELD_KEY.unused_key_from(&name, &taken);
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

/// `WorkspaceNotificationRule` hooks (`WorkspaceNotificationRuleService`):
/// - On create and on update: refuses a rule that could never post what it says, whoever saves
///   it ([`check_rule_can_post`]).
/// - On create: starts an on-call policy rule on the key updates when it is sent none.
/// - On update: keeps what on-call policy rules post when the edit leaves it out.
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

const EVENT_TYPE: &str = "eventType";
const WORKSPACE_TYPE: &str = "workspaceType";
const NOTIFICATION_RULE: &str = "notificationRule";

/// The columns that say which records a rule is for, where it posts them and what it posts.
const POSTS_BY: [&str; 3] = [EVENT_TYPE, WORKSPACE_TYPE, NOTIFICATION_RULE];

/// Refuses a rule that could never post what it says: updates its kind of rule has none of, or in
/// a way it cannot (`super::workspace_rule_updates`), conditions that none of its records can
/// match (`crate::workspace_conditions`), or nowhere to post (`crate::workspace_destinations`).
/// `before` is the stored rule that is changed into it: what its conditions name already stays.
async fn check_rule_can_post(
    service: &PgService,
    project_id: &str,
    rule: &mut PgRow,
    before: Option<&PgRow>,
) -> Result<(), DbError> {
    let text = |column: &str| extract_str(rule.get(column));
    let kind = text(EVENT_TYPE).and_then(|kind| WorkspaceEventType::from_value(&kind));
    let workspace = text(WORKSPACE_TYPE).and_then(|name| WorkspaceType::from_value(&name));
    let posts = rule
        .get_mut(NOTIFICATION_RULE)
        .filter(|rule| !rule.is_null());
    // A rule without one of them, or with a kind or a workspace that is none, is refused for
    // that, as a record of any table is.
    let (Some(kind), Some(workspace), Some(posts)) = (kind, workspace, posts) else {
        return Ok(());
    };
    check_updates_to_post(posts, kind, workspace)?;
    check_filter_condition(posts)?;
    if let Some(filters) = posts.get_mut("filters") {
        let before = before.and_then(|rule| rule.get(NOTIFICATION_RULE)?.get("filters"));
        check_conditions(service, project_id, kind, filters, before).await?;
    }
    let problem = destination_problem(posts, kind, workspace);
    problem.map_or(Ok(()), |problem| Err(DbError::BadData(problem)))
}

#[async_trait]
impl ModelHooks for WorkspaceNotificationRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if let Some(event_type) = extract_str(create_by.data.get("eventType")) {
            assert_may_set_up_security_rules(&create_by.props, &event_type)?;
        }
        start_on_key_updates(&mut create_by.data);
        if let Some(project_id) = project_id_of(&create_by.data, &create_by.props) {
            check_rule_can_post(ctx.service, &project_id, &mut create_by.data, None).await?;
        }
        Ok(OnCreate::new(create_by))
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        // A rule that posts security data, as sent or as stored, is changed only by those who
        // may set one up (`assertMaySetUpSecurityRules`).
        let is_root = update_by.props.is_root;
        let sent_security_type = extract_str(update_by.data.get("eventType"))
            .filter(|event_type| security_rule_refusal(event_type).is_some());
        let reads_stored_type = !is_root && sent_security_type.is_none();
        let is_written = |column: &&str| update_by.data.contains_key(*column);
        let rules = if reads_stored_type || POSTS_BY.iter().any(is_written) {
            let select = [
                "_id",
                "projectId",
                EVENT_TYPE,
                WORKSPACE_TYPE,
                NOTIFICATION_RULE,
            ];
            ctx.service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select_of(&select))
                .await?
        } else {
            Vec::new()
        };
        let security_type = sent_security_type.or_else(|| first_security_rule_type(&rules));
        if let Some(event_type) = security_type.filter(|_| !is_root) {
            assert_may_set_up_security_rules(&update_by.props, &event_type)?;
        }
        keep_updates_left_out(&mut update_by.data, &rules)?;
        for stored in &rules {
            let Some(mut rule) = row_after(stored, &update_by.data, &POSTS_BY) else {
                continue;
            };
            if let Some(project_id) = stored.get("projectId").and_then(relation_id::read) {
                check_rule_can_post(ctx.service, &project_id, &mut rule, Some(stored)).await?;
            }
            if let Some(posts) = update_by.data.get_mut(NOTIFICATION_RULE) {
                *posts = rule.remove(NOTIFICATION_RULE).unwrap_or_default();
            }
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

    /// Saving a Slack notification rule forgets cached missing channel names for the project so
    /// any newly added or fixed channel is looked up fresh (#21685).
    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let is_slack = extract_str(created.get(WORKSPACE_TYPE))
            .or_else(|| extract_str(on_create.create_by.data.get(WORKSPACE_TYPE)))
            .is_some_and(|w| w.eq_ignore_ascii_case("Slack"));
        if is_slack {
            if let Some(project_id) = project_id_of(&created, &on_create.create_by.props) {
                clear_missing_slack_channels_for_project(ctx.service, &project_id).await;
            }
        }
        Ok(created)
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        if let Some(project_id) =
            project_id_of(&on_update.update_by.query, &on_update.update_by.props)
                .or_else(|| project_id_of(&on_update.update_by.data, &on_update.update_by.props))
        {
            clear_missing_slack_channels_for_project(ctx.service, &project_id).await;
        }
        Ok(())
    }
}

/// Clears `miscData.missingChannelCache` on active Slack connections of `project_id` (#21685).
async fn clear_missing_slack_channels_for_project(service: &PgService, project_id: &str) {
    let Some(auth_table) = find_table("WorkspaceProjectAuthToken") else {
        return;
    };
    let mut query = Map::new();
    query.insert("projectId".to_string(), json!(project_id));
    query.insert("workspaceType".to_string(), json!("Slack"));
    let select = select_of(&["_id", "miscData"]);
    let Ok(found) = service
        .find_by(
            auth_table,
            query,
            Some(&select),
            None,
            0,
            10,
            &root_props(),
            false,
        )
        .await
    else {
        return;
    };
    for row in found.rows {
        let Some(row_id) = row
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|s| Uuid::parse_str(s).ok())
        else {
            continue;
        };
        let Some(mut misc) = row.get("miscData").and_then(Value::as_object).cloned() else {
            continue;
        };
        if misc.remove("missingChannelCache").is_none() {
            continue;
        }
        let mut update = Map::new();
        update.insert("miscData".to_string(), Value::Object(misc));
        let _ = service
            .update_one_by_id(auth_table, row_id, update, None, &root_props())
            .await;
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

    /// What somebody is told who gives a custom domain the subdomain of another address.
    fn subdomain_is_fixed_message(self) -> String {
        let kind = match self {
            Self::StatusPage => "status page",
            Self::Dashboard => "dashboard",
            Self::Form => "form",
        };
        format!("A {kind} domain's subdomain cannot be changed. Add the domain you want, then delete this one.")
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

/// The address of `subdomain` at `domain`: the domain itself without one.
fn address_of(subdomain: &str, domain: &str) -> String {
    if subdomain.is_empty() {
        domain.to_string()
    } else {
        format!("{subdomain}.{domain}")
    }
}

/// Shared custom-domain hooks for `StatusPageDomain`, `DashboardDomain`, and
/// `FormDomain`: verifies the parent `Domain` is verified, normalizes/validates
/// `subdomain`, computes `fullDomain`, enforces cross-kind uniqueness
/// (`CustomDomainConflicts`), generates `cnameVerificationToken`, and resets
/// SSL ordering flags on create. The full domain is worked out then and never
/// again, so an update that gives the domain another subdomain is refused.
#[derive(Debug, Clone, Copy)]
pub struct CustomDomainHooks {
    pub(super) kind: CustomDomainTableKind,
}

impl CustomDomainHooks {
    pub const fn new(kind: CustomDomainTableKind) -> Self {
        Self { kind }
    }

    /// Whether the custom domain `row` goes on at its address with `subdomain`: it is the one it
    /// has already, or the one of its address, which a row can have lost while a changed
    /// subdomain was still saved.
    fn keeps_its_address(self, row: &PgRow, subdomain: &str) -> bool {
        let stored = extract_str(row.get("subdomain"));
        if normalize_and_validate_subdomain(stored.as_deref(), self.kind)
            .is_ok_and(|stored| stored == subdomain)
        {
            return true;
        }
        let domain = row
            .get("domain")
            .and_then(|domain| extract_str(domain.get("domain")))
            .map(|domain| domain.trim().to_ascii_lowercase());
        domain.is_some_and(|domain| {
            extract_str(row.get("fullDomain")) == Some(address_of(subdomain, &domain))
        })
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
        let full_domain = address_of(&normalized_subdomain, &base_domain);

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
                    return Err(DbError::ValueTaken {
                        message: format!(
                            "{full_domain} is already in use: a domain can show only one status page, dashboard or form. Choose another subdomain, or remove {full_domain} where it is used first."
                        ),
                        key_columns: vec!["fullDomain".to_string()],
                        constraint: None,
                        field: Some("fullDomain".to_string()),
                        taken_by: None,
                    });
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
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("subdomain") {
            let is_fixed = || DbError::BadData(self.kind.subdomain_is_fixed_message());
            if self.kind == CustomDomainTableKind::Form {
                return Err(is_fixed());
            }
            let raw_subdomain = extract_str(update_by.data.get("subdomain"));
            let normalized = normalize_and_validate_subdomain(raw_subdomain.as_deref(), self.kind)?;
            let mut select = Map::from_iter(
                ["subdomain", "fullDomain"].map(|column| (column.to_string(), json!(true))),
            );
            select.insert("domain".to_string(), json!({ "domain": true }));
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;
            if !rows
                .iter()
                .all(|row| self.keeps_its_address(row, &normalized))
            {
                return Err(is_fixed());
            }
            update_by
                .data
                .insert("subdomain".to_string(), Value::String(normalized));
        }
        Ok(OnUpdate::new(update_by))
    }
}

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

/// Makes the people and teams a create form picked owners of the record. One that cannot be made
/// one now is `left` to do; one that is an owner already stays as they are.
pub(super) async fn attach_picked_owners(
    ctx: HookContext<'_>,
    project_id: &str,
    record_id: &str,
    picks: OwnerPicks<'_>,
    misc_data_props: &Map<String, Value>,
    left: &ou_db_pg::StepsLeft,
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
                    left.leave_unless_refused(&err);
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
                    left.leave_unless_refused(&err);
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
            // Kept one a line, however they were separated.
            let domains = allowed_email_domains(raw);
            if let Some(problem) = allowed_email_domains_problem(&domains) {
                return Err(DbError::BadData(problem));
            }
            let kept = if domains.is_empty() {
                Value::Null
            } else {
                Value::String(domains.join("\n"))
            };
            data.insert("allowedSubscriberEmailDomains".to_string(), kept);
        }
    }

    if let Some(ip_whitelist) = data.get("ipWhitelist") {
        if let Some(problem) = crate::form::validate_page_ip_allowlist(ip_whitelist) {
            return Err(DbError::BadData(problem));
        }
    }

    Ok(())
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
///   theme (`System`), visual theme (`Modern`), and subscriber footer text, gives a page whose
///   reports are on their schedule and the time of the first one, and checks picked
///   `miscDataProps.ownerUsers` / `ownerTeams`.
/// - On update: validates write settings (`privateUserSessionLengthInHours`, `theme`,
///   `visualTheme`, `allowedSubscriberEmailDomains`), lets visitors subscribe by SMS only where
///   the page's project sends SMS, and works out each page's next report, and the schedule it
///   lacks, when its reports are switched on or rescheduled.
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
        let Some(project_id) = project_id_of(&create_by.data, &create_by.props) else {
            return Err(DbError::BadData(
                "The status page has no project.".to_string(),
            ));
        };

        validate_status_page_write(&mut create_by.data)?;

        if self.billing_enabled || ctx.service.rbac().is_billing_enabled {
            let project_id = validate_uuid(&project_id)?;
            let plan = ProjectPlan::read(ctx, project_id).await?;
            if plan.is_unpaid {
                return Err(DbError::BadData(
                    UNPAID_SUBSCRIPTION_STATUS_PAGE_MESSAGE.to_string(),
                ));
            }
            if plan.is_free || create_by.props.current_plan == Some(PlanType::Free) {
                ProjectCountLimit::new(
                    "free-plan-status-pages",
                    project_id,
                    ctx.table,
                    self.free_plan_limit,
                    FREE_PLAN_STATUS_PAGE_LIMIT_MESSAGE,
                )
                .hold(ctx, &mut create_by)
                .await?;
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

        add_report_columns_to_create(&mut create_by.data)?;

        Ok(OnCreate::new(create_by))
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
            &on_create.steps_left,
        )
        .await;

        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        validate_status_page_write(&mut update_by.data)?;
        check_sms_is_on_where_visitors_subscribe_by_it(ctx, &mut update_by).await?;
        Ok(
            match add_report_columns_to_update(ctx, &mut update_by).await? {
                Some(of_pages) => {
                    OnUpdate::with_carry_forward(update_by, CarryForward::new(of_pages))
                }
                None => OnUpdate::new(update_by),
            },
        )
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        match on_update.carry_forward.take::<ReportColumnsOfPages>() {
            Some(of_pages) => write_report_columns_of_pages(ctx, of_pages, updated_ids).await,
            None => Ok(()),
        }
    }
}
