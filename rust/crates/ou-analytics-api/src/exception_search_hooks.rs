//! The exceptions whose text holds an IP address, when a scrub rule hashed it (Node's
//! `TelemetryExceptionService.bindHashedAddressSearch`).
//!
//! In a project whose IP Address rule hashes, an exception's message and stack trace hold the
//! project's token in place of the address. A list, a count or a count by group of the project's
//! exceptions that searches them for the address finds both, as the lists of logs, spans and
//! occurrences do ([`crate::hashed_address`]).

use crate::hashed_address::{bind_query_for_hashed_addresses, HashedAddressSignal};
use async_trait::async_trait;
use ou_db_pg::{
    DbError, FindBy, HookContext, HookRegistryError, ModelHooks, OnFind, PgHookRegistry,
};
use serde_json::Value;
use std::sync::Arc;

struct ExceptionSearchHooks;

#[async_trait]
impl ModelHooks for ExceptionSearchHooks {
    /// A count counts what this finds.
    async fn on_before_find(
        &self,
        ctx: HookContext<'_>,
        mut find_by: FindBy,
    ) -> Result<OnFind, DbError> {
        let project_id = find_by
            .query
            .get("projectId")
            .and_then(Value::as_str)
            .map(ToString::to_string)
            .or_else(|| find_by.props.tenant_id.clone());
        bind_query_for_hashed_addresses(
            &mut find_by.query,
            ctx.service.primary_pool(),
            ctx.service.encryption_secret(),
            project_id.as_deref(),
            find_by.props.is_multi_tenant_request,
            HashedAddressSignal::Exceptions,
        )
        .await;
        Ok(OnFind::new(find_by))
    }
}

/// Registers the hooks of this crate beside those the models' own crate registers.
pub fn register_model_hooks(registry: &mut PgHookRegistry) -> Result<(), HookRegistryError> {
    registry.register_additional("TelemetryException", Arc::new(ExceptionSearchHooks))
}
