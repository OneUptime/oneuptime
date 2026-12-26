//! What a read leaves out that no column names as a row's own: the changes made in a cloud
//! account. A change in the cloud names the account in an attribute, and no resource in
//! `primaryEntityId`. So an account that a label keeps from somebody is weighed by that attribute.
//!
//! Here too is what a read of OneUptime's own leaves out for its audience
//! (`ModelPermission.getRootScope`).

use ou_db_ch::QUERY_OR_GROUPS_KEY;
use ou_db_pg::ReadAudience;
use ou_schema_ir::ChTableDescriptor;
use serde_json::{json, Map, Value};

use crate::scope::{
    owned_through_for_table, CallerContext, OperationKind, OwnedThroughSpec, ScopeError,
    TelemetryReadScope,
};

/// The model of a cloud account.
pub(crate) const CLOUD_ACCOUNT: &str = "CloudAccount";

/// The attribute a change names the cloud account it was made in by.
const CLOUD_ACCOUNT_ID: &str = "oneuptime.cloud_account.id";

/// The attribute a change names the resource it was made to by, when OneUptime lists it.
const RESOURCE_ID: &str = "oneuptime.resource.id";

/// Whether the rows of `table` name the cloud account they are of in an attribute.
pub(crate) fn names_cloud_accounts(table: &ChTableDescriptor) -> bool {
    table.table_name == "ChangeEventV1"
}

/// Leaves what was changed in `accounts` out of what `query` finds in `table`. A change made to a
/// resource that OneUptime lists stays: like everything else about the resource, it is read by who
/// may read the resource.
pub(crate) fn leave_out_accounts(
    table: &ChTableDescriptor,
    accounts: &[String],
    query: &mut Map<String, Value>,
) {
    let left_out = TelemetryReadScope {
        readable_ids: None,
        blocked_ids: accounts.to_vec(),
    };
    let accounts = left_out.normalized_blocked_ids();
    if accounts.is_empty() || !names_cloud_accounts(table) {
        return;
    }
    query.insert(
        QUERY_OR_GROUPS_KEY.to_string(),
        json!([
            { "attributes": { CLOUD_ACCOUNT_ID: { "_type": "IncludesNone", "value": accounts } } },
            { "attributes": { RESOURCE_ID: { "_type": "NotNull" } } },
        ]),
    );
}

/// The resources whose rows a read for `audience` leaves out of the table `owned` describes: those
/// that telemetry belongs to, and the cloud accounts too where a row is an account's.
pub(crate) fn left_out_of(owned: &OwnedThroughSpec, audience: &ReadAudience) -> Vec<String> {
    let mut left_out = audience.telemetry_blocked_ids();
    if owned.parent_model == CLOUD_ACCOUNT {
        left_out.extend(audience.cloud_account_blocked_ids.iter().cloned());
    }
    left_out
}

/// What OneUptime's own request, or a server admin's, reaches of `table`: every row, unless it
/// reads for an audience. Then the rows of a resource that an owner or a label sets apart from one
/// of its readers are left out (`ModelPermission.getRootScope`). What it writes is not held to them.
pub(crate) fn scope_to_audience(
    caller: &CallerContext,
    table: &ChTableDescriptor,
    op: OperationKind,
    query: &mut Map<String, Value>,
) -> Result<TelemetryReadScope, ScopeError> {
    let (Some(audience), Some(owned), false) = (
        caller.audience(),
        owned_through_for_table(table.table_name),
        op.is_write(),
    ) else {
        return Ok(TelemetryReadScope::unrestricted());
    };
    let mut scope = TelemetryReadScope {
        readable_ids: None,
        blocked_ids: left_out_of(owned, audience),
    }
    .with_blocked_services(&caller.blocked_resource_ids);
    if owned.llm_privacy {
        scope = scope.with_blocked_services(&caller.llm_restricted_service_ids);
    }
    scope.apply_to_query(query, owned.fk_column)?;
    leave_out_accounts(table, &audience.cloud_account_blocked_ids, query);
    Ok(scope)
}
