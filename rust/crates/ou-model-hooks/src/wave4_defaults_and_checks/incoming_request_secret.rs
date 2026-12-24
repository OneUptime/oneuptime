//! `IncomingRequestSecret` lifecycle hooks (`IncomingRequestSecretService`, `#16550`):
//! - `on_before_create`: generates a 64-hex secret when omitted/blank, validates custom
//!   `secretValue` (`IncomingRequestSecretRules.getValueProblem`), trims `name`, validates
//!   or defaults `monitorAccess` to `"All Monitors"`, and removes unused `monitors`/`labels`.
//! - `check_update_before_references` & `on_before_update`: trims `name`, validates
//!   `monitorAccess`, clears unused `monitors`/`labels` to `[]` when `monitorAccess`
//!   changes, and records affected `projectId`s for policy cache eviction.
//! - `on_create_success`, `on_update_success`, `on_delete_success`, `on_hard_delete_success`:
//!   immediately evicts `incoming-request-secret-policy-v3-<projectId>` from shared cache.

use super::{extract_str, generate_random_hex_secret, is_missing_str};
use crate::deps::HookCache;
use crate::js;
use async_trait::async_trait;
use ou_db_pg::{
    relation_id, CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate,
    OnDelete, OnUpdate, PgRow, UpdateBy,
};
use serde_json::{Map, Value};
use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Valkey namespace matching `IncomingRequestSecretPolicy.NAMESPACE` and `ou-monitor/src/edge.rs`.
pub const INCOMING_REQUEST_SECRET_POLICY_NAMESPACE: &str = "incoming-request-secret-policy-v3";

const INCOMING_REQUEST_SECRET_MIN_LENGTH: usize = 16;
const INCOMING_REQUEST_SECRET_MAX_LENGTH: usize = 256;
const DEFAULT_INCOMING_REQUEST_SECRET_ACCESS: &str = "All Monitors";
const INVALID_MONITOR_ACCESS_MESSAGE: &str =
    "Monitor access must be All Monitors, Specific Monitors, or Monitors With Labels.";
const POLICY_EVICT_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Formats the Valkey policy key (`incoming-request-secret-policy-v3-<lowercaseProjectId>`).
pub fn incoming_request_secret_policy_cache_key(project_id: &str) -> String {
    format!(
        "{INCOMING_REQUEST_SECRET_POLICY_NAMESPACE}-{}",
        project_id.trim().to_ascii_lowercase()
    )
}

/// Validates a caller-supplied `secretValue` matching `IncomingRequestSecretRules.getValueProblem`.
pub(super) fn validate_incoming_request_secret_value(raw: &str) -> Result<String, DbError> {
    let trimmed = raw.trim();
    let char_count = trimmed.chars().count();
    if char_count < INCOMING_REQUEST_SECRET_MIN_LENGTH {
        return Err(DbError::BadData(format!(
            "An incoming request secret needs at least {INCOMING_REQUEST_SECRET_MIN_LENGTH} characters. Enter a longer one, or leave it empty and OneUptime generates a strong one."
        )));
    }
    if char_count > INCOMING_REQUEST_SECRET_MAX_LENGTH {
        return Err(DbError::BadData(format!(
            "An incoming request secret can have at most {INCOMING_REQUEST_SECRET_MAX_LENGTH} characters. Enter a shorter one, or leave it empty and OneUptime generates one."
        )));
    }
    if !trimmed.bytes().all(|b| (0x21..=0x7E).contains(&b)) {
        return Err(DbError::BadData(
            "An incoming request secret can only use letters, digits and the symbols on a keyboard, with no spaces, so it reaches OneUptime as it was typed. Remove the other characters, or leave it empty and OneUptime generates one."
                .to_string(),
        ));
    }
    Ok(trimmed.to_string())
}

fn read_monitor_access(val: &Value) -> Result<&'static str, DbError> {
    match val.as_str() {
        Some("All Monitors") => Ok("All Monitors"),
        Some("Specific Monitors") => Ok("Specific Monitors"),
        Some("Monitors With Labels") => Ok("Monitors With Labels"),
        _ => Err(DbError::BadData(INVALID_MONITOR_ACCESS_MESSAGE.to_string())),
    }
}

fn unused_lists_for_access(access: &str) -> &'static [&'static str] {
    match access {
        "All Monitors" => &["monitors", "labels"],
        "Specific Monitors" => &["labels"],
        "Monitors With Labels" => &["monitors"],
        _ => &[],
    }
}

fn apply_monitor_access_on_update(data: &mut PgRow) -> Result<(), DbError> {
    if let Some(val) = data.get("monitorAccess").cloned() {
        let access = read_monitor_access(&val)?;
        data.insert(
            "monitorAccess".to_string(),
            Value::String(access.to_string()),
        );
        for &unused in unused_lists_for_access(access) {
            data.insert(unused.to_string(), Value::Array(Vec::new()));
        }
    }
    Ok(())
}

fn trim_name_in_place(data: &mut PgRow) {
    if let Some(trimmed) = data
        .get("name")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
    {
        data.insert("name".to_string(), Value::String(trimmed));
    }
}

#[derive(Debug, Default)]
struct AffectedProjectsCarry {
    project_ids: Vec<String>,
}

#[derive(Clone, Default)]
pub(super) struct IncomingRequestSecretHooks {
    pub(super) cache: Option<Arc<dyn HookCache>>,
}

impl std::fmt::Debug for IncomingRequestSecretHooks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("IncomingRequestSecretHooks")
            .field("has_cache", &self.cache.is_some())
            .finish()
    }
}

impl IncomingRequestSecretHooks {
    async fn forget_policies(&self, project_ids: impl IntoIterator<Item = String>) {
        let Some(cache) = self.cache.as_ref() else {
            return;
        };
        let unique: BTreeSet<String> = project_ids
            .into_iter()
            .map(|id| id.trim().to_ascii_lowercase())
            .filter(|id| !id.is_empty())
            .collect();
        for project_id in unique {
            let key = incoming_request_secret_policy_cache_key(&project_id);
            match tokio::time::timeout(POLICY_EVICT_TIMEOUT, cache.delete(&key)).await {
                Ok(Ok(())) => {}
                Ok(Err(err)) => {
                    tracing::warn!(
                        project_id,
                        error = %err,
                        "failed to evict incoming-request-secret-policy-v3 cache entry"
                    );
                }
                Err(_) => {
                    tracing::warn!(
                        project_id,
                        "timed out evicting incoming-request-secret-policy-v3 cache entry"
                    );
                }
            }
        }
    }
}

#[async_trait]
impl ModelHooks for IncomingRequestSecretHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        if is_missing_str(create_by.data.get("secretValue")) {
            create_by.data.insert(
                "secretValue".to_string(),
                Value::String(generate_random_hex_secret()),
            );
        } else {
            let typed = create_by.data.get("secretValue");
            // A secret of digits alone may be sent as a number.
            let raw = extract_str(typed).or_else(|| typed.map(js::to_string));
            let validated = validate_incoming_request_secret_value(&raw.unwrap_or_default())?;
            create_by
                .data
                .insert("secretValue".to_string(), Value::String(validated));
        }

        trim_name_in_place(&mut create_by.data);

        let access = match create_by.data.get("monitorAccess") {
            None | Some(Value::Null) => DEFAULT_INCOMING_REQUEST_SECRET_ACCESS,
            Some(val) => read_monitor_access(val)?,
        };
        create_by.data.insert(
            "monitorAccess".to_string(),
            Value::String(access.to_string()),
        );
        for &unused in unused_lists_for_access(access) {
            create_by.data.remove(unused);
        }

        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        let project_id = created
            .get("projectId")
            .and_then(relation_id::read)
            .or_else(|| {
                on_create
                    .create_by
                    .data
                    .get("projectId")
                    .and_then(relation_id::read)
            })
            .or_else(|| on_create.create_by.props.normalized_tenant_id());
        if let Some(pid) = project_id {
            self.forget_policies([pid]).await;
        }
        Ok(created)
    }

    async fn check_update_before_references(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        trim_name_in_place(&mut update_by.data);
        apply_monitor_access_on_update(&mut update_by.data)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        trim_name_in_place(&mut update_by.data);
        apply_monitor_access_on_update(&mut update_by.data)?;

        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(ctx.table, &mut update_by, &select)
            .await?;
        let project_ids: Vec<String> = rows
            .iter()
            .filter_map(|row| row.get("projectId").and_then(relation_id::read))
            .collect();

        Ok(OnUpdate::with_carry_forward(
            update_by,
            CarryForward::new(AffectedProjectsCarry { project_ids }),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut projects = on_update
            .carry_forward
            .take::<AffectedProjectsCarry>()
            .map(|c| c.project_ids)
            .unwrap_or_default();
        if let Some(pid) = on_update.update_by.props.normalized_tenant_id() {
            projects.push(pid);
        }
        self.forget_policies(projects).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let select = Map::from_iter([
            ("_id".to_string(), Value::Bool(true)),
            ("projectId".to_string(), Value::Bool(true)),
        ]);
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(ctx.table, &mut delete_by, &select)
            .await?;
        let project_ids: Vec<String> = rows
            .iter()
            .filter_map(|row| row.get("projectId").and_then(relation_id::read))
            .collect();

        Ok(OnDelete::with_carry_forward(
            delete_by,
            CarryForward::new(AffectedProjectsCarry { project_ids }),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut projects = on_delete
            .carry_forward
            .take::<AffectedProjectsCarry>()
            .map(|c| c.project_ids)
            .unwrap_or_default();
        if let Some(pid) = on_delete.delete_by.props.normalized_tenant_id() {
            projects.push(pid);
        }
        self.forget_policies(projects).await;
        Ok(())
    }

    async fn on_hard_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        let mut projects = on_delete
            .carry_forward
            .take::<AffectedProjectsCarry>()
            .map(|c| c.project_ids)
            .unwrap_or_default();
        if let Some(pid) = on_delete.delete_by.props.normalized_tenant_id() {
            projects.push(pid);
        }
        self.forget_policies(projects).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn incoming_request_secret_validation_enforces_length_and_visible_ascii() {
        assert!(validate_incoming_request_secret_value("short-secret").is_err());
        assert!(validate_incoming_request_secret_value(&"a".repeat(257)).is_err());
        assert!(validate_incoming_request_secret_value("has a space inside!!").is_err());
        assert!(validate_incoming_request_secret_value("non-ascii-éééééééé").is_err());
        assert_eq!(
            validate_incoming_request_secret_value("  valid-secret-1234!  ").ok(),
            Some("valid-secret-1234!".to_string())
        );
    }
}
