//! Hooks of people's on-call notification rules (`UserNotificationRuleService.ts`,
//! `UserNotificationRuleAdminService.ts`). A rule says how one person is reached when they are
//! paged, and an administrator of the project may write one for somebody else:
//!
//! - a rule is for a member of the project it is written in, and reaches them only by ways they
//!   set up themselves. Whose rule it is, the database says, never the write;
//! - a rule reaches its owner some way or says not to page them, never both, and only one that
//!   pages their phone may repeat;
//! - a change of somebody else's rules is told to the audit log, rule by rule. The mail to the
//!   person they belong to is `ou-domain-core`'s `UserNotificationRuleAdminEmailHooks`.

use crate::js;
use crate::service_references::table_named;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, AuditEvent, AuditUpdate, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

/// One of the ways a rule can reach its owner. A write may name it by its id column or by the
/// relation beside it, which are one column of the database.
struct NotificationMethod {
    id_column: &'static str,
    relation: &'static str,
    label: &'static str,
    /// Where each person sets up their own. None for a custom channel, which is the
    /// installation's: every member's rules may use one that is on.
    table: Option<&'static str>,
}

const fn personal(
    id_column: &'static str,
    relation: &'static str,
    label: &'static str,
    table: &'static str,
) -> NotificationMethod {
    NotificationMethod {
        id_column,
        relation,
        label,
        table: Some(table),
    }
}

const CUSTOM_CHANNELS: &str = "CustomNotificationChannel";
const PUSH: &str = "userPushId";

const NOTIFICATION_METHODS: [NotificationMethod; 11] = [
    personal("userEmailId", "userEmail", "Email", "UserEmail"),
    personal("userSmsId", "userSms", "SMS", "UserSMS"),
    personal("userCallId", "userCall", "Call", "UserCall"),
    personal("userWhatsAppId", "userWhatsApp", "WhatsApp", "UserWhatsApp"),
    personal("userTelegramId", "userTelegram", "Telegram", "UserTelegram"),
    personal("userSlackId", "userSlack", "Slack", "UserSlack"),
    personal(
        "userMicrosoftTeamsId",
        "userMicrosoftTeams",
        "Microsoft Teams",
        "UserMicrosoftTeams",
    ),
    personal(
        "userMattermostId",
        "userMattermost",
        "Mattermost",
        "UserMattermost",
    ),
    personal(PUSH, "userPush", "Push", "UserPush"),
    personal("userWebhookId", "userWebhook", "Webhook", "UserWebhook"),
    NotificationMethod {
        id_column: "customNotificationChannelId",
        relation: "customNotificationChannel",
        label: "Custom Channel",
        table: None,
    },
];

/// How loud a push is (`PushNotificationLevel.ts`).
const PUSH_NOTIFICATION_LEVELS: [&str; 2] = ["Critical", "Standard"];

/// How often a push may repeat until somebody acknowledges, in minutes: 0 for once
/// (`NotificationRepeat.ts`).
const REPEAT_EVERY_MINUTES: [f64; 8] = [0.0, 1.0, 2.0, 3.0, 5.0, 10.0, 15.0, 30.0];

/// What a rule says besides how it reaches its owner, as the audit log keeps it.
const RULE_COLUMNS: [&str; 10] = [
    "_id",
    "userId",
    "projectId",
    "ruleType",
    "notifyAfterMinutes",
    "pushNotificationLevel",
    "repeatEveryMinutes",
    "isOptOut",
    "incidentSeverityId",
    "alertSeverityId",
];

fn id_in(row: &PgRow, column: &str) -> Option<String> {
    row.get(column).and_then(relation_id::read)
}

fn is_id_of(row: &PgRow, ids: &[Uuid]) -> bool {
    let id = id_in(row, "_id").and_then(|id| Uuid::parse_str(&id).ok());
    id.is_some_and(|id| ids.contains(&id))
}

fn rule_select() -> Map<String, Value> {
    let methods = NOTIFICATION_METHODS.iter().map(|method| method.id_column);
    let columns = RULE_COLUMNS.into_iter().chain(methods);
    columns
        .map(|column| (column.to_string(), Value::Bool(true)))
        .collect()
}

// ============================================================================
// What a rule may say
// ============================================================================

/// The minutes a rule repeats at, for a value it may hold.
fn repeat_minutes(value: Option<&Value>) -> Option<f64> {
    let minutes = value?.as_f64()?;
    REPEAT_EVERY_MINUTES.contains(&minutes).then_some(minutes)
}

fn is_repeating(value: Option<&Value>) -> bool {
    repeat_minutes(value).is_some_and(|minutes| minutes > 0.0)
}

/// Holds the values a write gives to the ones the pages know what to do with: a level they do
/// not know rings through Do Not Disturb, and an interval they do not know never repeats.
fn check_values(written: &PgRow) -> Result<(), DbError> {
    if let Some(level) = written.get("pushNotificationLevel") {
        let is_known = |level: &str| PUSH_NOTIFICATION_LEVELS.contains(&level);
        if !level.as_str().is_some_and(is_known) {
            return Err(DbError::BadData(format!(
                "Push notification level must be one of: {}.",
                PUSH_NOTIFICATION_LEVELS.join(", ")
            )));
        }
    }
    let repeat = written.get("repeatEveryMinutes");
    if repeat.is_some() && repeat_minutes(repeat).is_none() {
        let offered = REPEAT_EVERY_MINUTES.map(|minutes| minutes.to_string());
        return Err(DbError::BadData(format!(
            "Repeat every minutes must be one of: {}.",
            offered.join(", ")
        )));
    }
    let delay = written.get("notifyAfterMinutes").and_then(Value::as_f64);
    if delay.is_some_and(|minutes| minutes < 0.0) {
        return Err(DbError::BadData(
            "notifyAfterMinutes cannot be negative.".to_string(),
        ));
    }
    Ok(())
}

/// A rule reaches its owner some way, or says not to page them.
fn check_reach(is_opt_out: bool, has_method: bool) -> Result<(), DbError> {
    let refusal = match (is_opt_out, has_method) {
        (true, true) => "An opt-out notification rule cannot have a notification method. Remove the notification method, or turn off opt-out.",
        (false, false) => "Call, SMS, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost, Webhook, Custom Channel, Email, or Push notification is required",
        _ => return Ok(()),
    };
    Err(DbError::BadData(refusal.to_string()))
}

/// A call or a text again and again costs the project money, so only a push may repeat.
fn check_repeat(repeat: Option<&Value>, methods: &[&'static str]) -> Result<(), DbError> {
    if is_repeating(repeat) && !methods.contains(&PUSH) {
        return Err(DbError::BadData(
            "Only push notification rules can repeat until acknowledged.".to_string(),
        ));
    }
    Ok(())
}

/// The methods a rule is left with, by their id columns, once `written` is laid over `rule`. A
/// relation wins over the id column beside it, as it does when both are stored.
fn methods_after(written: &PgRow, rule: &PgRow) -> Vec<&'static str> {
    let has_id = |method: &&NotificationMethod| {
        let value = written
            .get(method.relation)
            .or_else(|| written.get(method.id_column))
            .or_else(|| rule.get(method.id_column));
        value.and_then(relation_id::read).is_some()
    };
    NOTIFICATION_METHODS
        .iter()
        .filter(has_id)
        .map(|method| method.id_column)
        .collect()
}

// ============================================================================
// Two names of one column
// ============================================================================

/// The ids a write names under the two names of one column, where they are two ids.
fn two_ids(written: &PgRow, id_column: &str, relation: &str) -> Option<(String, String)> {
    let (by_column, by_relation) = (id_in(written, id_column)?, id_in(written, relation)?);
    (!by_column.eq_ignore_ascii_case(&by_relation)).then_some((by_column, by_relation))
}

fn check_one_owner(written: &PgRow) -> Result<(), DbError> {
    match two_ids(written, "userId", "user") {
        None => Ok(()),
        Some((by_column, by_relation)) => Err(DbError::BadData(format!(
            "This notification rule names two different users: userId says {by_column} and user says {by_relation}. Send only one of them."
        ))),
    }
}

/// A rule may use several methods, each named once.
fn check_one_of_each_method(written: &PgRow) -> Result<(), DbError> {
    for method in &NOTIFICATION_METHODS {
        if let Some((by_column, by_relation)) = two_ids(written, method.id_column, method.relation)
        {
            return Err(DbError::BadData(format!(
                "This notification rule names two different {} notification methods: {} says {by_column} and {} says {by_relation}. Send only one of them.",
                method.label, method.id_column, method.relation
            )));
        }
    }
    Ok(())
}

/// Leaves a new rule's column under one name, with the id that would be stored: the relation's,
/// also where it names nobody. Only for a create: on an update the relations are nobody's to
/// write, so moving one's id into its id column would let it past the permission check.
fn fold_relation(written: &mut PgRow, id_column: &str, relation: &str) {
    let Some(value) = written.remove(relation).filter(|value| !value.is_null()) else {
        return;
    };
    match relation_id::read(&value) {
        Some(id) => written.insert(id_column.to_string(), Value::String(id)),
        None => written.remove(id_column),
    };
}

// ============================================================================
// Whose rule, and whose methods
// ============================================================================

/// A method a write names, and the name it came under.
struct NamedMethod {
    method: &'static NotificationMethod,
    sent_in: &'static str,
    id: String,
}

/// Every method a write names, under both names of each: whichever of the two is stored, it is
/// checked.
fn methods_named(written: &PgRow) -> Vec<NamedMethod> {
    let mut named: Vec<NamedMethod> = Vec::new();
    for method in &NOTIFICATION_METHODS {
        for sent_in in [method.id_column, method.relation] {
            let Some(id) = id_in(written, sent_in) else {
                continue;
            };
            let is_named = |other: &NamedMethod| {
                other.method.id_column == method.id_column && other.id.eq_ignore_ascii_case(&id)
            };
            if !named.iter().any(is_named) {
                named.push(NamedMethod {
                    method,
                    sent_in,
                    id,
                });
            }
        }
    }
    named
}

/// The first row of `table_name` that `query` finds, whoever may read it: what a check asks is
/// what the database holds, not what the caller may see of it.
async fn find_one(
    ctx: HookContext<'_>,
    table_name: &str,
    query: &[(&str, Value)],
    columns: &[&str],
) -> Result<Option<PgRow>, DbError> {
    let table = table_named(table_name)?;
    let query = query
        .iter()
        .map(|(column, value)| ((*column).to_string(), value.clone()))
        .collect();
    let select = columns
        .iter()
        .map(|column| ((*column).to_string(), Value::Bool(true)))
        .collect();
    let props = InteractionProps::root_no_hooks();
    let found = ctx
        .service
        .find_by(table, query, Some(&select), None, 0, 1, &props, false)
        .await?;
    Ok(found.rows.into_iter().next())
}

/// Holds the methods a write names to the ones their rule's `owner` set up: a rule that sent
/// one person's pages to another's phone would look right to both of them.
async fn check_methods_are_of(
    ctx: HookContext<'_>,
    owner: Option<&str>,
    named: &[NamedMethod],
) -> Result<(), DbError> {
    if named.is_empty() {
        return Ok(());
    }
    let owner = owner.filter(|id| !id.is_empty()).ok_or_else(|| {
        DbError::BadData(
            "A notification rule that names a notification method must have an owner.".to_string(),
        )
    })?;
    for NamedMethod {
        method,
        sent_in,
        id,
    } in named
    {
        let label = method.label;
        let by_id = [("_id", Value::String(id.clone()))];
        let missing = || {
            DbError::BadData(format!(
                "The {label} notification method referenced by this rule does not exist."
            ))
        };
        let Some(table_name) = method.table else {
            let channel = find_one(ctx, CUSTOM_CHANNELS, &by_id, &["name", "isEnabled"])
                .await?
                .ok_or_else(missing)?;
            if channel.get("isEnabled") != Some(&Value::Bool(true)) {
                let name = channel.get("name").and_then(Value::as_str);
                return Err(DbError::BadData(format!(
                    "{} is turned off, so a notification rule cannot use it. Your administrator can turn it on in the Admin Dashboard.",
                    name.filter(|name| !name.is_empty()).unwrap_or("This custom channel")
                )));
            }
            continue;
        };
        let its_owner = find_one(ctx, table_name, &by_id, &["userId"])
            .await?
            .and_then(|found| id_in(&found, "userId"))
            .ok_or_else(missing)?;
        if !its_owner.eq_ignore_ascii_case(owner) {
            return Err(DbError::BadData(format!(
                "The {label} notification method referenced by this rule belongs to a different user. A notification rule can only use notification methods owned by the user the rule belongs to. The offending value was sent in {sent_in}."
            )));
        }
    }
    Ok(())
}

/// Somebody else's rule is written by whoever may administer a project, for a member of that
/// project: one who accepted, as anybody can be invited by anybody.
async fn check_is_member(
    ctx: HookContext<'_>,
    user_id: &str,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let project_id = props.normalized_tenant_id().ok_or_else(|| {
        DbError::BadData(
            "A project is required to create a notification rule for another user.".to_string(),
        )
    })?;
    let membership = [
        ("projectId", Value::String(project_id)),
        ("userId", Value::String(user_id.to_string())),
        ("hasAcceptedInvitation", Value::Bool(true)),
    ];
    match find_one(ctx, "TeamMember", &membership, &["_id"]).await? {
        Some(_) => Ok(()),
        None => Err(DbError::BadData(format!(
            "Cannot create a notification rule for user {user_id} because they are not a member of this project."
        ))),
    }
}

/// Who a new rule is for, and that whoever writes it may write it: a rule that names nobody is
/// for them.
async fn check_new_rule_is_permitted(
    ctx: HookContext<'_>,
    create_by: &CreateBy,
) -> Result<(), DbError> {
    let props = &create_by.props;
    let owner = id_in(&create_by.data, "userId")
        .or_else(|| props.user_id.clone())
        .ok_or_else(|| {
            DbError::BadData(
                "A notification rule must belong to a user. Sign in as the user this rule is for, or name the user the rule belongs to.".to_string(),
            )
        })?;
    let is_their_own = |writer: &str| writer.eq_ignore_ascii_case(&owner);
    if !props.user_id.as_deref().is_some_and(is_their_own) {
        check_is_member(ctx, &owner, props).await?;
    }
    check_methods_are_of(ctx, Some(&owner), &methods_named(&create_by.data)).await
}

// ============================================================================
// Changes of somebody else's rules
// ============================================================================

/// What a write did to a rule.
#[derive(Clone, Copy)]
enum RuleChange<'a> {
    Created,
    /// It wrote these columns.
    Updated(&'a PgRow),
    Deleted,
}

/// Tells the server's log and the audit log of a rule changed by somebody it does not belong
/// to. `rule` is the rule as the database had it: before the change, or as it was created.
async fn tell_change(
    ctx: HookContext<'_>,
    change: RuleChange<'_>,
    rule: &PgRow,
    props: &InteractionProps,
) {
    let (Some(actor), Some(owner), Some(rule_id)) =
        (&props.user_id, id_in(rule, "userId"), id_in(rule, "_id"))
    else {
        return;
    };
    if actor.eq_ignore_ascii_case(&owner) {
        return;
    }
    let project_id = id_in(rule, "projectId").or_else(|| props.normalized_tenant_id());
    let operation = match change {
        RuleChange::Created => "create",
        RuleChange::Updated(_) => "update",
        RuleChange::Deleted => "delete",
    };
    tracing::info!(
        project_id = project_id.as_deref().unwrap_or_default(),
        user_id = owner,
        actor_user_id = actor,
        user_notification_rule_id = rule_id,
        "On-call notification rule {operation}d for user {owner} by a different user {actor}."
    );
    let Some(audit_log) = ctx.service.audit_emitter() else {
        return;
    };
    let (actor_type, actor_id) = props.actor_attribution();
    let event = AuditEvent {
        table_name: ctx.table.table_name.to_string(),
        operation: operation.to_string(),
        record_id: rule_id,
        tenant_id: project_id,
        user_id: props.user_id.clone(),
        actor_type: actor_type.to_string(),
        actor_id,
        api_key_name: props.api_key_name.clone(),
        mcp_client_name: props.mcp_client_name.clone(),
        workflow_name: props.workflow_name.clone(),
        workflow_run_as_audit: props.workflow_run_as_audit.clone(),
    };
    match change {
        // The new rule is there for the audit log to read.
        RuleChange::Created => audit_log.emit_audit(event).await,
        RuleChange::Updated(written) => {
            let mut before = rule.clone();
            before.retain(|column, _| written.contains_key(column));
            let update = AuditUpdate {
                event,
                before,
                after: written.clone(),
                include_columns: Vec::new(),
            };
            audit_log.record_update(update).await;
        }
        // The rule is gone, so the entry is all that is left to say what it was.
        RuleChange::Deleted => audit_log.record_delete(event, rule.clone()).await,
    }
}

#[derive(Debug, Default)]
pub(super) struct UserNotificationRuleHooks;

#[async_trait]
impl ModelHooks for UserNotificationRuleHooks {
    async fn check_create_before_references(
        &self,
        _ctx: HookContext<'_>,
        create_by: &mut CreateBy,
    ) -> Result<(), DbError> {
        check_values(&create_by.data)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        check_values(&update_by.data)
    }

    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        // First, so that everything after it reads the one owner that will be stored.
        check_one_owner(&create_by.data)?;
        fold_relation(&mut create_by.data, "userId", "user");
        if !create_by.props.is_root && !create_by.props.is_master_admin {
            check_new_rule_is_permitted(ctx, &create_by).await?;
        }
        // After whose methods they are: somebody else's phone is the finding to report, not that
        // it was sent twice.
        check_one_of_each_method(&create_by.data)?;
        for method in &NOTIFICATION_METHODS {
            fold_relation(&mut create_by.data, method.id_column, method.relation);
        }
        let methods = methods_after(&create_by.data, &Map::new());
        let is_opt_out = !js::is_falsy(create_by.data.get("isOptOut"));
        check_reach(is_opt_out, !methods.is_empty())?;
        check_repeat(create_by.data.get("repeatEveryMinutes"), &methods)?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let props = &on_create.create_by.props;
        tell_change(ctx, RuleChange::Created, &created, props).await;
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        let named = methods_named(&update_by.data);
        let is_checked = !update_by.props.is_root && !update_by.props.is_master_admin;
        let writes = |column: &str| update_by.data.contains_key(column);
        let writes_methods = NOTIFICATION_METHODS
            .iter()
            .any(|method| writes(method.id_column) || writes(method.relation));
        let changes_reach = writes_methods || writes("isOptOut");
        let changes_repeat =
            writes_methods || is_repeating(update_by.data.get("repeatEveryMinutes"));
        // Somebody's change of a rule is told to the audit log where the rule is another's.
        if !changes_reach && !changes_repeat && update_by.props.user_id.is_none() {
            return Ok(OnUpdate::new(update_by));
        }
        let rules = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &rule_select())
            .await?;
        if is_checked {
            let mut checked = HashSet::new();
            for rule in &rules {
                let owner = id_in(rule, "userId");
                if checked.insert(owner.clone()) {
                    check_methods_are_of(ctx, owner.as_deref(), &named).await?;
                }
            }
        }
        let written = &update_by.data;
        check_one_of_each_method(written)?;
        if changes_reach {
            for rule in &rules {
                let is_opt_out = written.get("isOptOut").or_else(|| rule.get("isOptOut"));
                check_reach(
                    !js::is_falsy(is_opt_out),
                    !methods_after(written, rule).is_empty(),
                )?;
            }
        }
        if changes_repeat {
            for rule in &rules {
                let repeat = "repeatEveryMinutes";
                check_repeat(
                    written.get(repeat).or_else(|| rule.get(repeat)),
                    &methods_after(written, rule),
                )?;
            }
        }
        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(rules),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rules = on_update.carry_forward.take::<Vec<PgRow>>();
        let UpdateBy { data, props, .. } = &on_update.update_by;
        for rule in rules.unwrap_or_default() {
            if is_id_of(&rule, updated_ids) {
                tell_change(ctx, RuleChange::Updated(data), &rule, props).await;
            }
        }
        Ok(())
    }

    /// Whose the rules are, read while they are there, with the delete held to them.
    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        // OneUptime deletes rules too, with the way of reaching people they used.
        if delete_by.props.user_id.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let rules = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &rule_select())
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(rules),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let rules = on_delete.carry_forward.take::<Vec<PgRow>>();
        for rule in rules.unwrap_or_default() {
            if is_id_of(&rule, deleted_ids) {
                let props = &on_delete.delete_by.props;
                tell_change(ctx, RuleChange::Deleted, &rule, props).await;
            }
        }
        Ok(())
    }
}
