//! Hooks for `DataAlert` (Node's `DataAlertService`).
//!
//! Read privacy filtering (`alertId` / `causeAlertId`) is enforced in `ou-db-pg`'s
//! `record_privacy` layer. This hook enforces create-time `alertId` presence and consistency.

use async_trait::async_trait;
use ou_db_pg::relation_id::read_consistent;
use ou_db_pg::{CreateBy, DbError, HookContext, ModelHooks, OnCreate};

/// Model hooks for `DataAlert`.
#[derive(Debug, Default, Clone, Copy)]
pub struct DataAlertHooks;

#[async_trait]
impl ModelHooks for DataAlertHooks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        let alert_id = read_consistent(&create_by.data, &["alertId", "alert"], "Alert")?;
        if alert_id.is_none() {
            return Err(DbError::BadData(
                "alertId is required when creating a DataAlert.".to_string(),
            ));
        }
        // Validate optional causeAlertId/causeAlert consistency when supplied.
        let _ = read_consistent(
            &create_by.data,
            &["causeAlertId", "causeAlert"],
            "Cause Alert",
        )?;
        Ok(OnCreate::new(create_by))
    }
}
