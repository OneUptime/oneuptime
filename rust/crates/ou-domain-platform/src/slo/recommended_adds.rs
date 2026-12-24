//! What "Add recommended rules" and "Use the recommended policy" share: the caller who adds, the
//! SLO read as that caller, the lock that makes a second request wait for the first, and what a
//! bulk add says of an SLO it could not add to (`Server/Utils/Slo/SloBulkRequest.ts`).

use super::routes::SLO_TABLE;
use crate::dashboards_integrations::dashboard_pg_service;
use crate::pg_slo::parse_window_type;
use crate::pg_store;
use crate::security_data_hooks::common::{id_of, object, select, table};
use crate::state::{PlatformDomainState, SloWindowType};
use crate::{
    assert_authenticated_project_principal, assert_can_write, assert_table_permission,
    PlatformError, RequestHeaders,
};
use ou_cache::redis_semaphore::{LockRequest, Semaphore};
use ou_db_pg::server_products::ProductKey;
use ou_db_pg::{DatabaseRequestType, DbError, InteractionProps, PgRow, PgService};
use ou_wire::ExceptionCode;
use serde_json::{json, Value};
use std::future::Future;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// How long the lock of an SLO lasts, and how long a second request waits for it: adding what is
/// recommended takes well under a second.
const LOCK_TIMEOUT: Duration = Duration::from_secs(30);

/// What a caller is told of an SLO they may not read, and of one there is none of.
pub(super) const SLO_NOT_FOUND: &str = "Service Level Objective not found.";

/// Something OneUptime recommends for an SLO, and adds to it when asked.
pub(super) struct Recommendation {
    /// What the log calls it.
    pub(super) name: &'static str,
    /// The table its rows are in.
    pub(super) table: &'static str,
    /// What a caller who may not create such rows is told.
    pub(super) refusal: &'static str,
    /// What the lock held for each SLO is for, under Node's name.
    pub(super) lock_namespace: &'static str,
    /// What a bulk add says of an SLO whose add failed for a reason that is not OneUptime's own
    /// sentence.
    pub(super) bulk_add_failed: &'static str,
}

/// The SLO a request names (`readServiceLevelObjectiveId`).
pub(super) fn read_slo_id(body: &Value) -> Result<Uuid, PlatformError> {
    body.get("serviceLevelObjectiveId")
        .and_then(Value::as_str)
        .and_then(|id| pg_store::id_of(id.trim()))
        .ok_or_else(|| PlatformError::Thrown {
            code: ExceptionCode::BadDataException,
            message: "serviceLevelObjectiveId must be the ID of a Service Level Objective."
                .to_string(),
        })
}

/// A caller who may add what is recommended to the SLOs of their project.
pub(super) struct Adder {
    what: &'static Recommendation,
    /// The server's state.
    pub(super) state: Arc<PlatformDomainState>,
    props: InteractionProps,
    /// The caller's project.
    pub(super) project_id: String,
}

impl Adder {
    /// The caller, once SLOs are switched on and they may create such rows: refused before
    /// anything is read, and asked again by each create.
    pub(super) async fn begin(
        what: &'static Recommendation,
        state: Arc<PlatformDomainState>,
        headers: &RequestHeaders,
    ) -> Result<Self, PlatformError> {
        headers.caller()?;
        state.assert_product_is_on(ProductKey::Slos).await?;
        let (principal, project_id) = assert_authenticated_project_principal(headers)?;
        assert_can_write(&principal)?;
        assert_table_permission(
            &principal,
            what.table,
            DatabaseRequestType::Create,
            what.refusal,
        )?;
        Ok(Self {
            what,
            state,
            props: headers.props()?.clone(),
            project_id,
        })
    }

    /// The database's service, with every table's hooks; `None` for a store without PostgreSQL.
    pub(super) fn service(&self) -> Option<Arc<PgService>> {
        let pool = self.state.store.pg_pool()?;
        Some(
            self.state
                .hooked_service
                .clone()
                .unwrap_or_else(|| Arc::new(dashboard_pg_service(pool, &self.state))),
        )
    }

    /// Runs `add` while holding the lock of the SLO: a second request for it waits for the
    /// first, and finds nothing left to add. When the lock cannot be taken, `add` runs without.
    pub(super) async fn in_turn<T>(&self, slo_id: Uuid, add: impl Future<Output = T>) -> T {
        let locks = Semaphore::from_backend(self.state.workspace_cache.as_valkey());
        let lock = LockRequest {
            lock_timeout: Some(LOCK_TIMEOUT),
            acquire_timeout: Some(LOCK_TIMEOUT),
            ..LockRequest::new(self.what.lock_namespace, slo_id.to_string())
        };
        let held = match locks.lock(lock).await {
            Ok(held) => {
                let _ = locks.release(&held).await;
                None
            }
            Err(error) => {
                tracing::error!(
                    project_id = %self.project_id,
                    %slo_id,
                    %error,
                    "could not take the lock for adding the recommended {}; adding them without one",
                    self.what.name
                );
                None
            }
        };
        let added = add.await;
        if let Some(held) = &held {
            if let Err(error) = locks.release(held).await {
                // It runs out on its own.
                tracing::error!(
                    project_id = %self.project_id,
                    %slo_id,
                    %error,
                    "could not release the lock for adding the recommended {}",
                    self.what.name
                );
            }
        }
        added
    }

    /// The window of the SLO, read as the caller: an SLO they may not read is not found.
    pub(super) async fn window_of(
        &self,
        slo_id: Uuid,
    ) -> Result<(SloWindowType, Option<u32>), DbError> {
        let not_found = || DbError::NotFound(SLO_NOT_FOUND.to_string());
        let id = slo_id.to_string();
        let Some(service) = self.service() else {
            let slo = self.state.store.get_slo(&self.project_id, &id).await;
            let slo = slo.map_err(store_failure)?.ok_or_else(not_found)?;
            return Ok((slo.window_type, slo.window_days));
        };
        let query = object([("_id", json!(id)), ("projectId", json!(self.project_id))]);
        let found = service
            .find_by(
                table(SLO_TABLE)?,
                query,
                Some(&select(&["_id", "windowType", "windowDays"])),
                None,
                0,
                1,
                &self.props,
                false,
            )
            .await?;
        let slo = found.rows.first().ok_or_else(not_found)?;
        let window_type = slo.get("windowType").and_then(Value::as_str);
        let window_days = slo.get("windowDays").and_then(Value::as_u64);
        Ok((
            parse_window_type(window_type.unwrap_or_default()),
            window_days.and_then(|days| u32::try_from(days).ok()),
        ))
    }

    /// Creates `row` as the caller, as one made by hand is, and gives back its id: the same
    /// permissions decide, the same hooks check it, and the audit log and the workflows hear of
    /// it.
    pub(super) async fn create(
        &self,
        service: &PgService,
        row: PgRow,
    ) -> Result<Option<String>, DbError> {
        let created = service
            .create(table(self.what.table)?, row, &self.props, Vec::new())
            .await?;
        Ok(id_of(&created.record, "_id"))
    }

    /// `Refused` when the caller may not add to the SLO and nothing was added, else `Failed`,
    /// with the reason in OneUptime's own words (`isSloBulkRefusal`, `getSloBulkErrorMessage`):
    /// a failure of the database is logged, not told.
    pub(super) fn why_not_added(
        &self,
        slo_id: &str,
        error: &DbError,
        was_anything_added: bool,
    ) -> (&'static str, String) {
        let is_refusal = matches!(
            error,
            DbError::NotFound(_)
                | DbError::NotAuthorized(_)
                | DbError::NotAuthenticated(_)
                | DbError::Forbidden(_)
                | DbError::PaymentRequired(_)
        );
        if is_refusal && !was_anything_added {
            return ("Refused", error.to_string());
        }
        tracing::error!(
            project_id = %self.project_id,
            %slo_id,
            %error,
            "could not add the recommended {} to an SLO",
            self.what.name
        );
        let message = match error {
            DbError::Database(_) => self.what.bulk_add_failed.to_string(),
            explained => explained.to_string(),
        };
        ("Failed", message)
    }
}

/// What the platform's store failed with.
pub(super) fn store_failure(error: PlatformError) -> DbError {
    DbError::ServiceUnavailable(error.to_string())
}

/// Runs `work` to its end even when the request that asked for it goes away, as Node's routes
/// ran: an SLO is not left with half of what it was to get, nor its lock with nobody to give it
/// back.
pub(super) async fn to_its_end<T: Send + 'static>(
    work: impl Future<Output = T> + Send + 'static,
) -> Result<T, DbError> {
    tokio::spawn(work).await.map_err(|stopped| {
        DbError::Database(format!(
            "adding what is recommended for an SLO stopped: {stopped}"
        ))
    })
}
