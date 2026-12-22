//! `DataSecurityCheckSettingService`'s hooks (Node's `DataSecurityCheckSettingService.ts` at
//! `9d77202ce4e`): a project's change to a built-in check - off, or another severity. The
//! check must be one the catalog has, and the severity one Security Operations uses. Either
//! changes which issues are open, so making, changing or removing one - putting the check back
//! as it ships - queues the project's evaluation.

use super::common::{id_of, select, SecurityDataHookDeps};
use super::data_rows::project_ids_of;
use super::data_security_jobs::{queue_data_security_evaluation, queue_data_security_evaluations};
use async_trait::async_trait;
use ou_db_pg::{
    CarryForward, CreateBy, DbError, DeleteBy, HookContext, ModelHooks, OnCreate, OnDelete,
    OnUpdate, PgRow, UpdateBy,
};
use serde_json::Value;
use uuid::Uuid;

/// The ids of Data Security's checks, in the catalog's order (`DATA_SECURITY_CHECKS` of
/// `Types/DataSecurity/DataSecurityCheckCatalog`).
pub const DATA_SECURITY_CHECK_IDS: [&str; 35] = [
    "public-read",
    "public-write",
    "public-access-not-blocked",
    "internet-reachable",
    "open-to-all-addresses",
    "snapshot-public",
    "snapshot-shared-externally",
    "shared-with-external-accounts",
    "readable-without-credentials",
    "not-encrypted-at-rest",
    "no-customer-managed-key",
    "encryption-in-transit-not-enforced",
    "weak-tls",
    "no-backups",
    "no-point-in-time-recovery",
    "deletion-protection-off",
    "deleted-data-not-recoverable",
    "access-not-logged",
    "shared-key-access",
    "object-acls-enabled",
    "many-readers",
    "unused-access",
    "secrets-stored",
    "card-security-codes-stored",
    "card-numbers-readable",
    "plaintext-passwords",
    "production-data-in-non-production",
    "stale-sensitive-data",
    "new-personal-data-column",
    "no-owner",
    "sensitive-data-in-telemetry",
    "secrets-in-telemetry",
    "residency-violation",
    "sensitive-data-to-ai",
    "sensitive-data-in-ai-store",
];

/// The severities Security Operations uses (`SecuritySeverity`).
pub const SECURITY_SEVERITIES: [&str; 4] = ["Critical", "High", "Medium", "Low"];

/// Why a check is refused that the catalog does not have.
pub const CHOOSE_A_CHECK_MESSAGE: &str = "Choose one of Data Security's checks.";

/// Why a severity is refused that Security Operations does not use.
pub const CHOOSE_A_SEVERITY_MESSAGE: &str = "Choose a severity: Critical, High, Medium or Low.";

/// `readSeverity`: none for an empty severity, the severity for one Security Operations uses;
/// any other is refused.
pub fn read_severity(value: Option<&Value>) -> Result<Option<&'static str>, DbError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) if text.is_empty() => Ok(None),
        Some(Value::String(text)) => SECURITY_SEVERITIES
            .iter()
            .copied()
            .find(|severity| severity == text)
            .map(Some)
            .ok_or_else(|| DbError::BadData(CHOOSE_A_SEVERITY_MESSAGE.to_string())),
        Some(_) => Err(DbError::BadData(CHOOSE_A_SEVERITY_MESSAGE.to_string())),
    }
}

/// The projects the rows an update or a delete writes are in, read before it (the rows are
/// gone by a delete's `onDeleteSuccess`).
struct ProjectsOfRows(Vec<String>);

/// `DataSecurityCheckSettingService`'s hooks.
#[derive(Debug, Clone)]
pub struct DataSecurityCheckSettingHooks {
    deps: SecurityDataHookDeps,
}

impl DataSecurityCheckSettingHooks {
    /// The hooks, queueing evaluations on the worker queue in `deps`'s database.
    pub fn new(deps: SecurityDataHookDeps) -> Self {
        Self { deps }
    }

    async fn queue_evaluations(&self, carry_forward: &mut CarryForward) {
        if let Some(ProjectsOfRows(project_ids)) = carry_forward.take::<ProjectsOfRows>() {
            queue_data_security_evaluations(
                self.deps.postgres.as_ref(),
                project_ids.iter().map(String::as_str),
            )
            .await;
        }
    }
}

fn project_ids_carried(rows: &[PgRow]) -> CarryForward {
    CarryForward::new(ProjectsOfRows(project_ids_of(rows)))
}

#[async_trait]
impl ModelHooks for DataSecurityCheckSettingHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let data = &create_by.data;
        let is_known = data
            .get("checkId")
            .and_then(Value::as_str)
            .is_some_and(|check_id| DATA_SECURITY_CHECK_IDS.contains(&check_id));
        if !is_known {
            return Err(DbError::BadData(CHOOSE_A_CHECK_MESSAGE.to_string()));
        }
        // Checked; a severity the check is given is stored as it is sent.
        read_severity(data.get("severityOverride"))?;
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_success(
        &self,
        _ctx: HookContext<'_>,
        _on_create: &mut OnCreate,
        created: PgRow,
    ) -> Result<PgRow, DbError> {
        if let Some(project_id) = id_of(&created, "projectId") {
            queue_data_security_evaluation(self.deps.postgres.as_ref(), &project_id).await;
        }
        Ok(created)
    }

    async fn on_before_update(
        &self,
        ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        if update_by.data.contains_key("severityOverride") {
            let severity = read_severity(update_by.data.get("severityOverride"))?;
            update_by.data.insert(
                "severityOverride".to_string(),
                severity.map_or(Value::Null, |severity| Value::String(severity.to_string())),
            );
        }
        let rows = ctx
            .service
            .find_rows_and_hold_update_to_them(
                ctx.table,
                &mut update_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        Ok(OnUpdate::with_carry_forward(
            update_by,
            project_ids_carried(&rows),
        ))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.queue_evaluations(&mut on_update.carry_forward).await;
        Ok(())
    }

    async fn on_before_delete(
        &self,
        ctx: HookContext<'_>,
        mut delete_by: DeleteBy,
    ) -> Result<OnDelete, DbError> {
        let rows = ctx
            .service
            .find_rows_and_hold_delete_to_them(
                ctx.table,
                &mut delete_by,
                &select(&["_id", "projectId"]),
            )
            .await?;
        Ok(OnDelete::with_carry_forward(
            delete_by,
            project_ids_carried(&rows),
        ))
    }

    async fn on_delete_success(
        &self,
        _ctx: HookContext<'_>,
        on_delete: &mut OnDelete,
        _deleted_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.queue_evaluations(&mut on_delete.carry_forward).await;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_severity_is_one_security_operations_uses_or_none() {
        assert_eq!(read_severity(None).ok(), Some(None));
        assert_eq!(read_severity(Some(&json!(null))).ok(), Some(None));
        assert_eq!(read_severity(Some(&json!(""))).ok(), Some(None));
        assert_eq!(read_severity(Some(&json!("High"))).ok(), Some(Some("High")));
        for refused in [json!("high"), json!("Severe"), json!(3), json!(["High"])] {
            assert!(
                matches!(
                    read_severity(Some(&refused)),
                    Err(DbError::BadData(message)) if message == CHOOSE_A_SEVERITY_MESSAGE
                ),
                "{refused}"
            );
        }
    }

    #[test]
    fn the_catalog_names_each_check_once() {
        let mut ids = DATA_SECURITY_CHECK_IDS.to_vec();
        ids.sort_unstable();
        ids.dedup();
        assert_eq!(ids.len(), DATA_SECURITY_CHECK_IDS.len());
        assert!(DATA_SECURITY_CHECK_IDS.contains(&"no-owner"));
        assert!(DATA_SECURITY_CHECK_IDS.contains(&"secrets-in-telemetry"));
    }
}
