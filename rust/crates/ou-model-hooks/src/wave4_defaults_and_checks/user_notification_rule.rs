//! `UserNotificationRule` create/update/delete validation and admin-change auditing
//! (`UserNotificationRuleService.ts` + `UserNotificationRuleAdminService.ts`, `A5-T2-01`).

use super::project_id_of;
use async_trait::async_trait;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    relation_id, AuditEvent, CarryForward, CreateBy, DbError, DeleteBy, HookContext,
    InteractionProps, ModelHooks, OnCreate, OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::collections::HashSet;
use uuid::Uuid;

struct NotificationMethodDescriptor {
    id_column: &'static str,
    relation_column: &'static str,
    table_name: Option<&'static str>,
    label: &'static str,
}

/// All 11 delivery channels supported on `UserNotificationRule` (10 user-owned channels +
/// shared `CustomNotificationChannel`), matching `UserNotificationRuleAdminService.ts`.
const NOTIFICATION_METHODS: &[NotificationMethodDescriptor] = &[
    NotificationMethodDescriptor {
        id_column: "userEmailId",
        relation_column: "userEmail",
        table_name: Some("UserEmail"),
        label: "Email",
    },
    NotificationMethodDescriptor {
        id_column: "userSmsId",
        relation_column: "userSms",
        table_name: Some("UserSMS"),
        label: "SMS",
    },
    NotificationMethodDescriptor {
        id_column: "userCallId",
        relation_column: "userCall",
        table_name: Some("UserCall"),
        label: "Call",
    },
    NotificationMethodDescriptor {
        id_column: "userWhatsAppId",
        relation_column: "userWhatsApp",
        table_name: Some("UserWhatsApp"),
        label: "WhatsApp",
    },
    NotificationMethodDescriptor {
        id_column: "userTelegramId",
        relation_column: "userTelegram",
        table_name: Some("UserTelegram"),
        label: "Telegram",
    },
    NotificationMethodDescriptor {
        id_column: "userSlackId",
        relation_column: "userSlack",
        table_name: Some("UserSlack"),
        label: "Slack",
    },
    NotificationMethodDescriptor {
        id_column: "userMicrosoftTeamsId",
        relation_column: "userMicrosoftTeams",
        table_name: Some("UserMicrosoftTeams"),
        label: "Microsoft Teams",
    },
    NotificationMethodDescriptor {
        id_column: "userMattermostId",
        relation_column: "userMattermost",
        table_name: Some("UserMattermost"),
        label: "Mattermost",
    },
    NotificationMethodDescriptor {
        id_column: "userPushId",
        relation_column: "userPush",
        table_name: Some("UserPush"),
        label: "Push",
    },
    NotificationMethodDescriptor {
        id_column: "userWebhookId",
        relation_column: "userWebhook",
        table_name: Some("UserWebhook"),
        label: "Webhook",
    },
    NotificationMethodDescriptor {
        id_column: "customNotificationChannelId",
        relation_column: "customNotificationChannel",
        table_name: None,
        label: "Custom Channel",
    },
];

const PUSH_NOTIFICATION_LEVELS: &[&str] = &["Critical", "Standard"];
const REPEAT_EVERY_MINUTES_ALLOWED: &[i64] = &[0, 1, 2, 3, 5, 10, 15, 30];

struct MethodReference {
    supplied_column: &'static str,
    table_name: Option<&'static str>,
    label: &'static str,
    method_id: String,
}

struct AffectedRuleSnapshot {
    id: Uuid,
    user_id: Option<String>,
    project_id: Option<String>,
}

struct AdminRuleUpdateCarry {
    affected: Vec<AffectedRuleSnapshot>,
}

struct AdminRuleDeleteCarry {
    deleted: Vec<AffectedRuleSnapshot>,
}

fn read_opt_out_bool(val: Option<&Value>) -> bool {
    match val {
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => s.eq_ignore_ascii_case("true"),
        Some(Value::Number(n)) => n.as_i64().is_some_and(|v| v != 0),
        _ => false,
    }
}

fn read_repeat_every_minutes_strict(val: &Value) -> Result<i64, DbError> {
    let parsed = match val {
        Value::Number(n) => n.as_i64().or_else(|| {
            n.as_f64()
                .filter(|f| f.is_finite() && f.fract() == 0.0)
                .map(|f| f as i64)
        }),
        _ => None,
    };
    if let Some(mins) = parsed {
        if REPEAT_EVERY_MINUTES_ALLOWED.contains(&mins) {
            return Ok(mins);
        }
    }
    Err(DbError::BadData(
        "Repeat every minutes must be one of: 0, 1, 2, 3, 5, 10, 15, 30.".to_string(),
    ))
}

fn read_repeat_every_minutes_lenient(val: Option<&Value>) -> i64 {
    let Some(v) = val else {
        return 0;
    };
    read_repeat_every_minutes_strict(v).unwrap_or_default()
}

fn check_scalar_fields(data: &PgRow) -> Result<(), DbError> {
    if let Some(level) = data.get("pushNotificationLevel") {
        let ok = level
            .as_str()
            .is_some_and(|s| PUSH_NOTIFICATION_LEVELS.contains(&s));
        if !ok {
            return Err(DbError::BadData(format!(
                "Push notification level must be one of: {}.",
                PUSH_NOTIFICATION_LEVELS.join(", ")
            )));
        }
    }
    if let Some(repeat) = data.get("repeatEveryMinutes") {
        let _ = read_repeat_every_minutes_strict(repeat)?;
    }
    if let Some(notify_after) = data.get("notifyAfterMinutes") {
        if !notify_after.is_null() {
            let mins = notify_after
                .as_i64()
                .or_else(|| notify_after.as_f64().map(|f| f as i64));
            if let Some(m) = mins {
                if m < 0 {
                    return Err(DbError::BadData(
                        "notifyAfterMinutes cannot be negative.".to_string(),
                    ));
                }
            }
        }
    }
    Ok(())
}

fn assert_one_rule_owner(data: &PgRow) -> Result<(), DbError> {
    let from_id = data.get("userId").and_then(relation_id::read);
    let from_rel = data.get("user").and_then(relation_id::read);
    if let (Some(a), Some(b)) = (from_id, from_rel) {
        if !a.eq_ignore_ascii_case(&b) {
            return Err(DbError::BadData(format!(
                "This notification rule names two different users: userId says {a} and user says {b}. Send only one of them."
            )));
        }
    }
    Ok(())
}

fn collapse_rule_owner_on_create(data: &mut PgRow) {
    let Some(rel_val) = data.remove("user") else {
        return;
    };
    if rel_val.is_null() {
        return;
    }
    match relation_id::read(&rel_val) {
        Some(id) => {
            data.insert("userId".to_string(), Value::String(id));
        }
        None => {
            data.remove("userId");
        }
    }
}

fn collect_method_references(data: &PgRow) -> Vec<MethodReference> {
    let mut refs = Vec::new();
    let mut seen = HashSet::new();
    for desc in NOTIFICATION_METHODS {
        for supplied in [desc.id_column, desc.relation_column] {
            let Some(id) = data.get(supplied).and_then(relation_id::read) else {
                continue;
            };
            let key = format!("{}:{}", desc.id_column, id.to_ascii_lowercase());
            if seen.insert(key) {
                refs.push(MethodReference {
                    supplied_column: supplied,
                    table_name: desc.table_name,
                    label: desc.label,
                    method_id: id,
                });
            }
        }
    }
    refs
}

fn assert_one_method_per_channel(data: &PgRow) -> Result<(), DbError> {
    for desc in NOTIFICATION_METHODS {
        let from_id = data.get(desc.id_column).and_then(relation_id::read);
        let from_rel = data.get(desc.relation_column).and_then(relation_id::read);
        if let (Some(a), Some(b)) = (from_id, from_rel) {
            if !a.eq_ignore_ascii_case(&b) {
                return Err(DbError::BadData(format!(
                    "This notification rule names two different {} notification methods: {} says {a} and {} says {b}. Send only one of them.",
                    desc.label, desc.id_column, desc.relation_column
                )));
            }
        }
    }
    Ok(())
}

fn collapse_method_relations_on_create(data: &mut PgRow) {
    for desc in NOTIFICATION_METHODS {
        let Some(rel_val) = data.remove(desc.relation_column) else {
            continue;
        };
        if rel_val.is_null() {
            continue;
        }
        match relation_id::read(&rel_val) {
            Some(id) => {
                data.insert(desc.id_column.to_string(), Value::String(id));
            }
            None => {
                data.remove(desc.id_column);
            }
        }
    }
}

fn mentions_any_method_column(data: &PgRow) -> bool {
    NOTIFICATION_METHODS
        .iter()
        .any(|d| data.contains_key(d.id_column) || data.contains_key(d.relation_column))
}

fn method_ids_after_patch(patch: &PgRow, current_row: &PgRow) -> Vec<(&'static str, String)> {
    let mut active = Vec::new();
    for desc in NOTIFICATION_METHODS {
        let resolved = if let Some(rel) = patch.get(desc.relation_column) {
            relation_id::read(rel)
        } else if let Some(id_val) = patch.get(desc.id_column) {
            relation_id::read(id_val)
        } else {
            current_row.get(desc.id_column).and_then(relation_id::read)
        };
        if let Some(id) = resolved {
            active.push((desc.id_column, id));
        }
    }
    active
}

fn assert_rule_is_coherent(is_opt_out: bool, active_method_count: usize) -> Result<(), DbError> {
    if active_method_count > 1 {
        return Err(DbError::BadData(
            "A notification rule can target only one notification method at a time.".to_string(),
        ));
    }
    if is_opt_out && active_method_count > 0 {
        return Err(DbError::BadData(
            "An opt-out notification rule cannot have a notification method. Remove the notification method, or turn off opt-out.".to_string(),
        ));
    }
    if !is_opt_out && active_method_count == 0 {
        return Err(DbError::BadData(
            "Call, SMS, WhatsApp, Telegram, Slack, Microsoft Teams, Mattermost, Webhook, Custom Channel, Email, or Push notification is required".to_string(),
        ));
    }
    Ok(())
}

fn assert_repeat_is_for_push_rule(repeat_every_minutes: i64, has_push: bool) -> Result<(), DbError> {
    if repeat_every_minutes != 0 && !has_push {
        return Err(DbError::BadData(
            "Only push notification rules can repeat until acknowledged.".to_string(),
        ));
    }
    Ok(())
}

async fn assert_methods_belong_to_owner(
    ctx: &HookContext<'_>,
    owner_user_id: Option<&str>,
    refs: &[MethodReference],
) -> Result<(), DbError> {
    if refs.is_empty() {
        return Ok(());
    }
    let owner = owner_user_id.filter(|s| !s.trim().is_empty()).ok_or_else(|| {
        DbError::BadData(
            "A notification rule that names a notification method must have an owner.".to_string(),
        )
    })?;
    let root = InteractionProps::root_no_hooks();

    for reference in refs {
        if let Some(table_name) = reference.table_name {
            let Some(mt) = find_table(table_name) else {
                continue;
            };
            let mut q = Map::new();
            q.insert(
                "_id".to_string(),
                Value::String(reference.method_id.clone()),
            );
            let sel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("userId".to_string(), Value::Bool(true)),
            ]);
            let found = ctx
                .service
                .find_by(mt, q, Some(&sel), None, 0, 1, &root, false)
                .await?;
            let method_owner = found
                .rows
                .first()
                .and_then(|r| r.get("userId"))
                .and_then(relation_id::read);
            let Some(method_owner) = method_owner else {
                return Err(DbError::BadData(format!(
                    "The {} notification method referenced by this rule does not exist.",
                    reference.label
                )));
            };
            if !method_owner.eq_ignore_ascii_case(owner) {
                return Err(DbError::BadData(format!(
                    "The {} notification method referenced by this rule belongs to a different user. A notification rule can only use notification methods owned by the user the rule belongs to. The offending value was sent in {}.",
                    reference.label, reference.supplied_column
                )));
            }
        } else {
            // CustomNotificationChannel: shared across project, must exist and be enabled.
            let Some(ch_table) = find_table("CustomNotificationChannel") else {
                continue;
            };
            let mut q = Map::new();
            q.insert(
                "_id".to_string(),
                Value::String(reference.method_id.clone()),
            );
            let sel = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("name".to_string(), Value::Bool(true)),
                ("isEnabled".to_string(), Value::Bool(true)),
            ]);
            let found = ctx
                .service
                .find_by(ch_table, q, Some(&sel), None, 0, 1, &root, false)
                .await?;
            let Some(channel) = found.rows.first() else {
                return Err(DbError::BadData(
                    "The Custom Channel notification method referenced by this rule does not exist."
                        .to_string(),
                ));
            };
            if channel.get("isEnabled").and_then(Value::as_bool) != Some(true) {
                let name = channel
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or("This custom channel");
                return Err(DbError::BadData(format!(
                    "{name} is turned off, so a notification rule cannot use it. Your administrator can turn it on in the Admin Dashboard."
                )));
            }
        }
    }
    Ok(())
}

async fn assert_target_user_is_accepted_project_member(
    ctx: &HookContext<'_>,
    target_user_id: &str,
    project_id: Option<&str>,
) -> Result<(), DbError> {
    let Some(pid) = project_id.filter(|s| !s.trim().is_empty()) else {
        return Err(DbError::BadData(
            "A project is required to create a notification rule for another user.".to_string(),
        ));
    };
    let Some(tm_table) = find_table("TeamMember") else {
        return Ok(());
    };
    let mut q = Map::new();
    q.insert("projectId".to_string(), Value::String(pid.to_string()));
    q.insert(
        "userId".to_string(),
        Value::String(target_user_id.to_string()),
    );
    q.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    let sel = Map::from_iter([("_id".to_string(), Value::Bool(true))]);
    let found = ctx
        .service
        .find_by(
            tm_table,
            q,
            Some(&sel),
            None,
            0,
            1,
            &InteractionProps::root_no_hooks(),
            false,
        )
        .await?;
    if found.rows.is_empty() {
        return Err(DbError::BadData(format!(
            "Cannot create a notification rule for user {target_user_id} because they are not a member of this project."
        )));
    }
    Ok(())
}

fn rule_audit_select() -> Map<String, Value> {
    let mut sel = Map::from_iter([
        ("_id".to_string(), Value::Bool(true)),
        ("userId".to_string(), Value::Bool(true)),
        ("projectId".to_string(), Value::Bool(true)),
        ("ruleType".to_string(), Value::Bool(true)),
        ("notifyAfterMinutes".to_string(), Value::Bool(true)),
        ("pushNotificationLevel".to_string(), Value::Bool(true)),
        ("repeatEveryMinutes".to_string(), Value::Bool(true)),
        ("isOptOut".to_string(), Value::Bool(true)),
    ]);
    for desc in NOTIFICATION_METHODS {
        sel.insert(desc.id_column.to_string(), Value::Bool(true));
    }
    sel
}

async fn record_admin_rule_audit(
    ctx: &HookContext<'_>,
    operation: &'static str,
    actor_user_id: &str,
    owner_user_id: &str,
    project_id: Option<&str>,
    rule_id: &str,
    props: &InteractionProps,
) {
    tracing::info!(
        project_id = project_id.unwrap_or(""),
        owner_user_id = %owner_user_id,
        actor_user_id = %actor_user_id,
        user_notification_rule_id = %rule_id,
        action = %operation,
        "On-call notification rule {operation}d for user {owner_user_id} by a different user {actor_user_id}."
    );
    let Some(emitter) = ctx.service.audit_emitter() else {
        return;
    };
    let actor_type = if props.is_master_admin {
        "MasterAdmin"
    } else if props.is_root {
        "System"
    } else if props.api_key_id.is_some() {
        "APIKey"
    } else if props.mcp_client_name.is_some() {
        "MCPOAuth"
    } else {
        "User"
    };
    emitter
        .emit_audit(AuditEvent {
            table_name: ctx.table.table_name.to_string(),
            operation: operation.to_string(),
            record_id: rule_id.to_string(),
            tenant_id: project_id.map(ToString::to_string),
            user_id: Some(actor_user_id.to_string()),
            actor_type: actor_type.to_string(),
            actor_id: Some(actor_user_id.to_string()),
            api_key_name: props.api_key_name.clone(),
            mcp_client_name: props.mcp_client_name.clone(),
            workflow_name: props.workflow_name.clone(),
            workflow_run_as_audit: props.workflow_run_as_audit.clone(),
        })
        .await;
}

#[derive(Debug, Default)]
pub(super) struct UserNotificationRuleHooks;

#[async_trait]
impl ModelHooks for UserNotificationRuleHooks {
    async fn on_before_create(
        &self,
        ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        check_scalar_fields(&create_by.data)?;
        assert_one_rule_owner(&create_by.data)?;
        collapse_rule_owner_on_create(&mut create_by.data);

        let is_internal = create_by.props.is_root || create_by.props.is_master_admin;
        let references = collect_method_references(&create_by.data);

        if !is_internal {
            let rule_owner = create_by
                .data
                .get("userId")
                .and_then(relation_id::read)
                .or_else(|| create_by.props.user_id.clone())
                .ok_or_else(|| {
                    DbError::BadData(
                        "A notification rule must belong to a user. Sign in as the user this rule is for, or name the user the rule belongs to.".to_string(),
                    )
                })?;
            let is_for_other = create_by
                .props
                .user_id
                .as_deref()
                .is_none_or(|actor| !actor.eq_ignore_ascii_case(&rule_owner));
            let project_id = project_id_of(&create_by.data, &create_by.props);
            if is_for_other {
                assert_target_user_is_accepted_project_member(
                    &ctx,
                    &rule_owner,
                    project_id.as_deref(),
                )
                .await?;
            }
            assert_methods_belong_to_owner(&ctx, Some(&rule_owner), &references).await?;
        }

        assert_one_method_per_channel(&create_by.data)?;
        collapse_method_relations_on_create(&mut create_by.data);

        let active_methods = method_ids_after_patch(&create_by.data, &Map::new());
        let is_opt_out = read_opt_out_bool(create_by.data.get("isOptOut"));
        assert_rule_is_coherent(is_opt_out, active_methods.len())?;

        let repeat = read_repeat_every_minutes_lenient(create_by.data.get("repeatEveryMinutes"));
        let has_push = active_methods.iter().any(|(col, _)| *col == "userPushId");
        assert_repeat_is_for_push_rule(repeat, has_push)?;

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let actor_id = on_create.create_by.props.user_id.as_deref();
        let owner_id = created.get("userId").and_then(relation_id::read);
        if let (Some(actor), Some(owner)) = (actor_id, owner_id.as_deref()) {
            if !actor.eq_ignore_ascii_case(owner) {
                let project_id = created
                    .get("projectId")
                    .and_then(relation_id::read)
                    .or_else(|| on_create.create_by.props.normalized_tenant_id());
                let rule_id = created
                    .get("_id")
                    .and_then(relation_id::read)
                    .unwrap_or_default();
                record_admin_rule_audit(
                    &ctx,
                    "create",
                    actor,
                    owner,
                    project_id.as_deref(),
                    &rule_id,
                    &on_create.create_by.props,
                )
                .await;
            }
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        check_scalar_fields(&update_by.data)?;
        let references = collect_method_references(&update_by.data);
        let is_internal = update_by.props.is_root || update_by.props.is_master_admin;

        let mentions_method = mentions_any_method_column(&update_by.data);
        let touches_coherence = update_by.data.contains_key("isOptOut") || mentions_method;
        let touches_repeat =
            read_repeat_every_minutes_lenient(update_by.data.get("repeatEveryMinutes")) != 0
                || mentions_method;
        let needs_rows = (!references.is_empty() && !is_internal)
            || touches_coherence
            || touches_repeat
            || update_by.props.user_id.is_some();

        if !needs_rows {
            return Ok(OnUpdate::new(update_by));
        }

        let sel = rule_audit_select();
        let affected_rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &sel)
            .await?;

        if !references.is_empty() && !is_internal {
            let mut validated_owners = HashSet::new();
            for row in &affected_rows {
                let persisted_owner = row.get("userId").and_then(relation_id::read);
                let owner_key = persisted_owner
                    .as_deref()
                    .unwrap_or("")
                    .to_ascii_lowercase();
                if validated_owners.insert(owner_key) {
                    assert_methods_belong_to_owner(&ctx, persisted_owner.as_deref(), &references)
                        .await?;
                }
            }
        }

        assert_one_method_per_channel(&update_by.data)?;

        if touches_coherence {
            for row in &affected_rows {
                let active_after = method_ids_after_patch(&update_by.data, row);
                let is_opt_out_after = if update_by.data.contains_key("isOptOut") {
                    read_opt_out_bool(update_by.data.get("isOptOut"))
                } else {
                    read_opt_out_bool(row.get("isOptOut"))
                };
                assert_rule_is_coherent(is_opt_out_after, active_after.len())?;
            }
        }

        if touches_repeat {
            for row in &affected_rows {
                let active_after = method_ids_after_patch(&update_by.data, row);
                let has_push = active_after.iter().any(|(col, _)| *col == "userPushId");
                let repeat_after = if update_by.data.contains_key("repeatEveryMinutes") {
                    read_repeat_every_minutes_lenient(update_by.data.get("repeatEveryMinutes"))
                } else {
                    read_repeat_every_minutes_lenient(row.get("repeatEveryMinutes"))
                };
                assert_repeat_is_for_push_rule(repeat_after, has_push)?;
            }
        }

        let snapshots: Vec<AffectedRuleSnapshot> = affected_rows
            .into_iter()
            .filter_map(|row| {
                let id = row
                    .get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
                Some(AffectedRuleSnapshot {
                    id,
                    user_id: row.get("userId").and_then(relation_id::read),
                    project_id: row.get("projectId").and_then(relation_id::read),
                })
            })
            .collect();

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(AdminRuleUpdateCarry {
                affected: snapshots,
            }),
        ))
    }

    async fn on_update_success(
        &self,
        ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(actor) = on_update.update_by.props.user_id.as_deref() else {
            return Ok(());
        };
        let Some(carry) = on_update.carry_forward.take::<AdminRuleUpdateCarry>() else {
            return Ok(());
        };
        let updated_set: HashSet<Uuid> = updated_ids.iter().copied().collect();
        for snap in carry.affected {
            if !updated_set.is_empty() && !updated_set.contains(&snap.id) {
                continue;
            }
            let Some(owner) = snap.user_id.as_deref() else {
                continue;
            };
            if actor.eq_ignore_ascii_case(owner) {
                continue;
            }
            let project_id = snap
                .project_id
                .or_else(|| on_update.update_by.props.normalized_tenant_id());
            record_admin_rule_audit(
                &ctx,
                "update",
                actor,
                owner,
                project_id.as_deref(),
                &snap.id.to_string(),
                &on_update.update_by.props,
            )
            .await;
        }
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        if delete_by.props.user_id.is_none() {
            return Ok(OnDelete::new(delete_by));
        }
        let sel = rule_audit_select();
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &sel)
            .await?;
        let snapshots: Vec<AffectedRuleSnapshot> = rows
            .into_iter()
            .filter_map(|row| {
                let id = row
                    .get("_id")
                    .and_then(relation_id::read)
                    .and_then(|s| Uuid::parse_str(s.trim()).ok())?;
                Some(AffectedRuleSnapshot {
                    id,
                    user_id: row.get("userId").and_then(relation_id::read),
                    project_id: row.get("projectId").and_then(relation_id::read),
                })
            })
            .collect();
        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(AdminRuleDeleteCarry { deleted: snapshots }),
        ))
    }

    async fn on_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let Some(actor) = on_delete.delete_by.props.user_id.as_deref() else {
            return Ok(());
        };
        let Some(carry) = on_delete.carry_forward.take::<AdminRuleDeleteCarry>() else {
            return Ok(());
        };
        let deleted_set: HashSet<Uuid> = deleted_ids.iter().copied().collect();
        for snap in carry.deleted {
            if !deleted_set.is_empty() && !deleted_set.contains(&snap.id) {
                continue;
            }
            let Some(owner) = snap.user_id.as_deref() else {
                continue;
            };
            if actor.eq_ignore_ascii_case(owner) {
                continue;
            }
            let project_id = snap
                .project_id
                .or_else(|| on_delete.delete_by.props.normalized_tenant_id());
            record_admin_rule_audit(
                &ctx,
                "delete",
                actor,
                owner,
                project_id.as_deref(),
                &snap.id.to_string(),
                &on_delete.delete_by.props,
            )
            .await;
        }
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.on_delete_success(ctx, on_delete, deleted_ids).await
    }
}
