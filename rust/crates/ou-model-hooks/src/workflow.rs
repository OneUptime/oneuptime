//! Hooks for `Workflow` (Node's `WorkflowService`).
//!
//! - Validates `webhookSigningSecret` (`whsec_` prefix + standard Base64 decoding to 16..=512 bytes),
//!   strips caller-supplied `isWebhookSigningSecretSet` and `graphRevision`, and stamps
//!   `isWebhookSigningSecretSet` in `on_create_permitted` / `on_update_permitted`.
//! - Normalizes `runAs` (`Default`, `ProjectOwner`, `CustomRole`), clears `runAsCustomRoleId` when
//!   not `CustomRole`, strips caller `runAsGiven*` columns, and stamps `runAsGivenAt` /
//!   `runAsGivenByUserId` / `runAsGivenByApiKeyId` when raised.
//! - Generates `webhookSecretKey` (UUID v4) and its SHA-256 hex `webhookSecretKeyHash` on create.
//! - Denormalizes `triggerId` and `triggerArguments` from `graph`.
//! - Increments `graphRevision` when `graph` is updated and enforces optimistic concurrency via
//!   `misc_data_props.graphRevision` (`409 Conflict` on mismatch).

use crate::js;
use async_trait::async_trait;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine;
use chrono::Utc;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use uuid::Uuid;

/// Prefix required on Standard Webhooks signing secrets.
pub const WEBHOOK_SIGNING_SECRET_PREFIX: &str = "whsec_";

const MIN_SIGNING_SECRET_BYTES: usize = 16;
const MAX_SIGNING_SECRET_BYTES: usize = 512;

const SERVER_ONLY_WORKFLOW_COLUMNS: &[&str] = &[
    "isWebhookSigningSecretSet",
    "graphRevision",
    "runAsGivenAt",
    "runAsGivenByUserId",
    "runAsGivenByUser",
    "runAsGivenByApiKeyId",
    "runAsGivenByApiKey",
    "webhookSecretKeyHash",
    "triggerId",
    "triggerArguments",
];

const VALID_RUN_AS: &[&str] = &["Default", "ProjectOwner", "CustomRole"];

#[derive(Debug, Clone)]
struct WorkflowCreateCarry {
    is_webhook_signing_secret_set: bool,
    webhook_secret_key: String,
    webhook_secret_key_hash: String,
    run_as: String,
    graph_trigger: Option<(Option<String>, Value)>,
}

/// Model hooks for `Workflow`.
#[derive(Debug, Default, Clone, Copy)]
pub struct WorkflowHooks;

fn root_no_hooks() -> InteractionProps {
    let mut props = InteractionProps::root();
    props.ignore_hooks = true;
    props
}

fn sha256_hex(raw: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(raw.as_bytes());
    hex::encode(hasher.finalize())
}

fn strip_server_managed_columns(data: &mut PgRow) {
    for col in SERVER_ONLY_WORKFLOW_COLUMNS {
        data.remove(*col);
    }
}

/// Validates a non-empty `webhookSigningSecret`: must start with `whsec_` and decode as standard
/// Base64 to 16..=512 bytes.
fn validate_webhook_signing_secret(raw: &str) -> Result<String, DbError> {
    let trimmed = js::trim(raw);
    let Some(encoded) = trimmed.strip_prefix(WEBHOOK_SIGNING_SECRET_PREFIX) else {
        return Err(DbError::BadData(
            "Webhook signing secret must start with 'whsec_' followed by base64-encoded bytes."
                .to_string(),
        ));
    };
    if encoded.is_empty() {
        return Err(DbError::BadData(
            "Webhook signing secret must contain valid base64 bytes after 'whsec_'.".to_string(),
        ));
    }
    let decoded = BASE64_STANDARD.decode(encoded).map_err(|_| {
        DbError::BadData(
            "Webhook signing secret must contain valid base64 after 'whsec_'.".to_string(),
        )
    })?;
    if decoded.len() < MIN_SIGNING_SECRET_BYTES || decoded.len() > MAX_SIGNING_SECRET_BYTES {
        return Err(DbError::BadData(format!(
            "Webhook signing secret must decode to between {MIN_SIGNING_SECRET_BYTES} and {MAX_SIGNING_SECRET_BYTES} bytes."
        )));
    }
    Ok(trimmed.to_string())
}

/// Extracts `(triggerId, triggerArguments)` from a workflow `graph` JSON object, matching
/// `WorkflowService.saveTriggerFromGraph`.
fn extract_trigger_from_graph(graph: &Value) -> Option<(Option<String>, Value)> {
    let obj = graph.as_object()?;
    let nodes = obj.get("nodes")?.as_array()?;

    let mut trigger_id: Option<String> = None;
    let mut trigger_args = Value::Object(Map::new());

    for node in nodes {
        let Some(node_data) = node.get("data").and_then(Value::as_object) else {
            continue;
        };
        let is_trigger = node_data
            .get("componentType")
            .and_then(Value::as_str)
            .is_some_and(|t| t == "Trigger");
        let is_real_node = node_data
            .get("nodeType")
            .and_then(Value::as_str)
            .is_none_or(|t| t == "Node");
        if is_trigger && is_real_node {
            trigger_id = node_data
                .get("metadataId")
                .or_else(|| node_data.get("componentId"))
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string);
            trigger_args = node_data
                .get("arguments")
                .cloned()
                .filter(|v| !v.is_null())
                .unwrap_or_else(|| Value::Object(Map::new()));
        }
    }

    Some((trigger_id, trigger_args))
}

fn normalize_run_as_value(value: Option<&Value>) -> Result<String, DbError> {
    let Some(val) = value else {
        return Ok("Default".to_string());
    };
    if val.is_null() {
        return Ok("Default".to_string());
    }
    let Some(s) = val.as_str() else {
        return Err(DbError::BadData(
            "runAs must be one of Default, ProjectOwner, or CustomRole.".to_string(),
        ));
    };
    let trimmed = js::trim(s);
    if trimmed.is_empty() {
        return Ok("Default".to_string());
    }
    if !VALID_RUN_AS.contains(&trimmed) {
        return Err(DbError::BadData(format!(
            "Invalid runAs value '{trimmed}'. Valid values are Default, ProjectOwner, CustomRole."
        )));
    }
    Ok(trimmed.to_string())
}

fn parse_expected_graph_revision(val: &Value) -> Result<i64, DbError> {
    match val {
        Value::Number(n) => {
            if let Some(i) = n.as_i64().filter(|i| *i >= 0) {
                Ok(i)
            } else {
                Err(DbError::BadData(
                    "miscDataProps.graphRevision must be a non-negative whole number.".to_string(),
                ))
            }
        }
        _ => Err(DbError::BadData(
            "miscDataProps.graphRevision must be a non-negative whole number.".to_string(),
        )),
    }
}

fn stamp_run_as_giver(data: &mut PgRow, run_as: &str, props: &InteractionProps) {
    if run_as == "Default" {
        data.insert("runAsGivenAt".to_string(), Value::Null);
        data.insert("runAsGivenByUserId".to_string(), Value::Null);
        data.insert("runAsGivenByApiKeyId".to_string(), Value::Null);
    } else {
        data.insert(
            "runAsGivenAt".to_string(),
            Value::String(Utc::now().to_rfc3339()),
        );
        match props.user_id.as_deref().filter(|s| !s.is_empty()) {
            Some(uid) => {
                data.insert(
                    "runAsGivenByUserId".to_string(),
                    Value::String(uid.to_string()),
                );
            }
            None => {
                data.insert("runAsGivenByUserId".to_string(), Value::Null);
            }
        }
        match props.api_key_id.as_deref().filter(|s| !s.is_empty()) {
            Some(kid) => {
                data.insert(
                    "runAsGivenByApiKeyId".to_string(),
                    Value::String(kid.to_string()),
                );
            }
            None => {
                data.insert("runAsGivenByApiKeyId".to_string(), Value::Null);
            }
        }
    }
}

#[async_trait]
impl ModelHooks for WorkflowHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        strip_server_managed_columns(&mut create_by.data);

        // webhookSigningSecret validation & normalization
        let mut is_webhook_signing_secret_set = false;
        if let Some(raw_val) = create_by.data.get("webhookSigningSecret").cloned() {
            if raw_val.is_null() {
                create_by.data.remove("webhookSigningSecret");
            } else {
                let Some(s) = raw_val.as_str() else {
                    return Err(DbError::BadData(
                        "webhookSigningSecret must be a string.".to_string(),
                    ));
                };
                if js::trim(s).is_empty() {
                    create_by.data.remove("webhookSigningSecret");
                } else {
                    let validated = validate_webhook_signing_secret(s)?;
                    create_by
                        .data
                        .insert("webhookSigningSecret".to_string(), Value::String(validated));
                    is_webhook_signing_secret_set = true;
                }
            }
        }

        // runAs normalization
        let run_as = normalize_run_as_value(create_by.data.get("runAs"))?;
        create_by
            .data
            .insert("runAs".to_string(), Value::String(run_as.clone()));
        if run_as != "CustomRole" {
            create_by
                .data
                .insert("runAsCustomRoleId".to_string(), Value::Null);
            create_by.data.remove("runAsCustomRole");
        } else {
            let role_id = read_consistent(
                &create_by.data,
                &["runAsCustomRoleId", "runAsCustomRole"],
                "Custom Role",
            )?;
            if role_id.is_none() {
                return Err(DbError::BadData(
                    "runAsCustomRoleId is required when runAs is set to CustomRole.".to_string(),
                ));
            }
        }

        // webhookSecretKey (NO_CREATE for non-root, so stamp in on_create_permitted)
        let supplied_secret = if create_by.props.is_root {
            create_by
                .data
                .get("webhookSecretKey")
                .and_then(Value::as_str)
                .map(js::trim)
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
        } else {
            create_by.data.remove("webhookSecretKey");
            None
        };
        let webhook_secret_key = supplied_secret.unwrap_or_else(|| Uuid::new_v4().to_string());
        let webhook_secret_key_hash = sha256_hex(&webhook_secret_key);

        let graph_trigger = create_by
            .data
            .get("graph")
            .and_then(extract_trigger_from_graph);

        let carry = WorkflowCreateCarry {
            is_webhook_signing_secret_set,
            webhook_secret_key,
            webhook_secret_key_hash,
            run_as,
            graph_trigger,
        };

        Ok(OnCreate::with_carry_forward(
            create_by,
            CarryForward::new(carry),
        ))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        let Some(carry) = on_create
            .carry_forward
            .get::<WorkflowCreateCarry>()
            .cloned()
        else {
            return Ok(());
        };
        let props = on_create.create_by.props.clone();
        let data = &mut on_create.create_by.data;

        data.insert(
            "isWebhookSigningSecretSet".to_string(),
            Value::Bool(carry.is_webhook_signing_secret_set),
        );
        data.insert("graphRevision".to_string(), Value::from(0));
        data.insert(
            "webhookSecretKey".to_string(),
            Value::String(carry.webhook_secret_key),
        );
        data.insert(
            "webhookSecretKeyHash".to_string(),
            Value::String(carry.webhook_secret_key_hash),
        );

        if carry.run_as != "Default" {
            stamp_run_as_giver(data, &carry.run_as, &props);
        }

        if let Some((trigger_id, trigger_args)) = carry.graph_trigger {
            data.insert(
                "triggerId".to_string(),
                trigger_id.map_or(Value::Null, Value::String),
            );
            data.insert("triggerArguments".to_string(), trigger_args);
        }

        Ok(())
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        strip_server_managed_columns(&mut update_by.data);

        // webhookSigningSecret handling
        if let Some(raw_val) = update_by.data.get("webhookSigningSecret").cloned() {
            if !raw_val.is_null() {
                let Some(s) = raw_val.as_str() else {
                    return Err(DbError::BadData(
                        "webhookSigningSecret must be a string.".to_string(),
                    ));
                };
                if js::trim(s).is_empty() {
                    // Empty update preserves existing signing secret.
                    update_by.data.remove("webhookSigningSecret");
                } else {
                    let validated = validate_webhook_signing_secret(s)?;
                    update_by
                        .data
                        .insert("webhookSigningSecret".to_string(), Value::String(validated));
                }
            }
        }

        // runAs handling
        let mut custom_role_needs_existing_check = false;
        if update_by.data.contains_key("runAs") {
            let run_as = normalize_run_as_value(update_by.data.get("runAs"))?;
            update_by
                .data
                .insert("runAs".to_string(), Value::String(run_as.clone()));
            if run_as != "CustomRole" {
                update_by
                    .data
                    .insert("runAsCustomRoleId".to_string(), Value::Null);
                update_by.data.remove("runAsCustomRole");
            } else {
                let role_id = read_consistent(
                    &update_by.data,
                    &["runAsCustomRoleId", "runAsCustomRole"],
                    "Custom Role",
                )?;
                if role_id.is_none() {
                    custom_role_needs_existing_check = true;
                }
            }
        }

        let updates_graph = update_by.data.contains_key("graph");
        let expected_rev = update_by
            .misc_data_props
            .get("graphRevision")
            .filter(|v| !v.is_null())
            .map(parse_expected_graph_revision)
            .transpose()?;

        if updates_graph || custom_role_needs_existing_check {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("graphRevision".to_string(), Value::Bool(true)),
                ("runAsCustomRoleId".to_string(), Value::Bool(true)),
            ]);
            let rows = ctx
                .service
                .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
                .await?;

            if custom_role_needs_existing_check {
                for row in &rows {
                    let has_existing_role = row
                        .get("runAsCustomRoleId")
                        .and_then(Value::as_str)
                        .is_some_and(|s| !s.is_empty());
                    if !has_existing_role {
                        return Err(DbError::BadData(
                            "runAsCustomRoleId is required when runAs is set to CustomRole."
                                .to_string(),
                        ));
                    }
                }
            }

            if updates_graph {
                if let Some(expected) = expected_rev {
                    if rows.len() > 1 {
                        return Err(DbError::BadData(
                            "Optimistic graphRevision check can only be used when updating a single workflow."
                                .to_string(),
                        ));
                    }
                    if let Some(row) = rows.first() {
                        let current = row
                            .get("graphRevision")
                            .and_then(Value::as_i64)
                            .unwrap_or(0);
                        if current != expected {
                            return Err(DbError::Conflict(
                                "This workflow was updated by someone else. Please reload and try again."
                                    .to_string(),
                            ));
                        }
                    }
                }
            }
        }

        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        if let Some(secret_val) = update_by.data.get("webhookSigningSecret") {
            update_by.data.insert(
                "isWebhookSigningSecretSet".to_string(),
                Value::Bool(!secret_val.is_null()),
            );
        }

        if let Some(secret_key) = update_by
            .data
            .get("webhookSecretKey")
            .and_then(Value::as_str)
            .map(js::trim)
            .filter(|s| !s.is_empty())
        {
            update_by.data.insert(
                "webhookSecretKeyHash".to_string(),
                Value::String(sha256_hex(secret_key)),
            );
        }

        if let Some(run_as) = update_by
            .data
            .get("runAs")
            .and_then(Value::as_str)
            .map(ToString::to_string)
        {
            let props = update_by.props.clone();
            stamp_run_as_giver(&mut update_by.data, &run_as, &props);
        }

        if let Some(graph) = update_by.data.get("graph").cloned() {
            let select = Map::from_iter([
                ("_id".to_string(), Value::Bool(true)),
                ("graphRevision".to_string(), Value::Bool(true)),
            ]);
            let found = ctx
                .service
                .find_by(
                    ctx.table,
                    update_by.query.clone(),
                    Some(&select),
                    None,
                    0,
                    update_by.limit,
                    &root_no_hooks(),
                    false,
                )
                .await?;
            let max_rev = found
                .rows
                .iter()
                .filter_map(|row| row.get("graphRevision").and_then(Value::as_i64))
                .max()
                .unwrap_or(0);
            update_by
                .data
                .insert("graphRevision".to_string(), Value::from(max_rev + 1));

            if let Some((trigger_id, trigger_args)) = extract_trigger_from_graph(&graph) {
                update_by.data.insert(
                    "triggerId".to_string(),
                    trigger_id.map_or(Value::Null, Value::String),
                );
                update_by
                    .data
                    .insert("triggerArguments".to_string(), trigger_args);
            } else if graph.is_null() {
                update_by.data.insert("triggerId".to_string(), Value::Null);
                update_by
                    .data
                    .insert("triggerArguments".to_string(), Value::Object(Map::new()));
            }
        }

        Ok(())
    }
}
