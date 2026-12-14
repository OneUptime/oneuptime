//! What a caller's grants to create a model reach, asked of a record as it will be saved
//! (Node's `CreateScopePermission`, asked through `DatabaseService.checkCreateScope` and
//! `checkCreateScopeOf`). `PgService`'s creates ask it themselves; a domain flow that adds a
//! record on a caller's behalf around them asks it with `PgService::check_create_scope_of`.

use crate::props::{DbError, InteractionProps};
use crate::service::PgService;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{Map, Value};
use uuid::Uuid;

/// A record a domain flow is creating, not saved yet, that the row it asks
/// `PgService::check_create_scope_of` about names (Node's `PendingRecord`): the incident whose
/// owners are picked in its create form, the on-call policy created with its first escalation
/// rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRecord {
    /// Its table, as `find_table` names it.
    pub table_name: &'static str,
    /// Its id, the one the row names it by.
    pub id: Uuid,
    /// The labels it is created with.
    pub label_ids: Vec<Uuid>,
    /// Whether its creator becomes one of its owners once it is saved (Node's
    /// `DatabaseService.autoOwnerOnCreate`).
    pub owned_by_creator: bool,
}

impl PgService {
    /// Node's `DatabaseService.checkCreateScopeOf`, of the caller's grants scoped to Owned
    /// (`check_owned_create`): whether the caller's grants to create `table` reach `row`, a
    /// record a domain flow adds for the caller without `create` - the owners picked in an
    /// incident's or an alert's create form (`OwnerRuleAssignment`), an on-call policy's first
    /// escalation rule, an episode's members. Call it on the row as it will be saved and before
    /// saving it, and before saving `pending` - the record the row names that is not saved yet -
    /// so a row the grants do not reach refuses the whole flow rather than being dropped after
    /// it. A pending record its creator will own counts as a parent the caller owns. Root and
    /// master admin callers are let through, and `PgService::create` asks the same of the
    /// record it creates.
    pub async fn check_create_scope_of(
        &self,
        table: &PgTableDescriptor,
        row: &Map<String, Value>,
        props: &InteractionProps,
        pending: Option<&PendingRecord>,
    ) -> Result<(), DbError> {
        let owned_parent_ids: Vec<String> = pending
            .filter(|pending| pending.owned_by_creator)
            .map(|pending| pending.id.to_string())
            .into_iter()
            .collect();
        self.check_owned_create(table, row, props, &owned_parent_ids)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::metadata::find_table;
    use crate::props::{PermissionScope, UserPermission, UserTenantAccessPermission, UserType};
    use crate::service::{InMemoryPgExecutor, PgServiceConfig};
    use serde_json::json;
    use std::sync::Arc;

    const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
    const USER: &str = "22222222-2222-4222-8222-222222222222";
    const TEAM: &str = "33333333-3333-4333-8333-333333333333";
    const POLICY: &str = "44444444-4444-4444-8444-444444444444";

    fn uuid(id: &str) -> Result<Uuid, uuid::Error> {
        Uuid::parse_str(id)
    }

    /// A row naming a pending policy is let through on a grant scoped to Owned once the policy
    /// is one its creator will own, as Node's `checkCreateScopeOf` passes its `pending` record
    /// as an owned parent; not while it is not, nor where the record pending is not one its
    /// creator will own.
    #[tokio::test]
    async fn a_row_may_name_a_pending_record_its_creator_will_own(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let service = PgService::new(
            Arc::new(InMemoryPgExecutor::new()),
            PgServiceConfig::default(),
        );
        let rules = find_table("OnCallDutyPolicyEscalationRule").ok_or("no such table")?;
        let mut grant = UserPermission::allow("CreateProjectOnCallDutyPolicyEscalationRule")
            .with_scope(PermissionScope::Owned);
        grant.team_id = Some(TEAM.to_string());
        let mut props = InteractionProps::public();
        props.user_type = UserType::User;
        props.user_id = Some(USER.to_string());
        props.tenant_id = Some(PROJECT.to_string());
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![grant],
                is_sso_sign_in_awaited: false,
            },
        );
        let mut row = Map::new();
        row.insert("onCallDutyPolicyId".to_string(), json!(POLICY));
        let mut policy = PendingRecord {
            table_name: "OnCallDutyPolicy",
            id: uuid(POLICY)?,
            label_ids: Vec::new(),
            owned_by_creator: true,
        };

        service
            .check_create_scope_of(rules, &row, &props, Some(&policy))
            .await?;
        let refusal = DbError::NotAuthorized(
            "Your access lets you create Escalation Rules only for the On-Call Policies you or your teams own."
                .to_string(),
        );
        assert_eq!(
            service
                .check_create_scope_of(rules, &row, &props, None)
                .await,
            Err(refusal.clone())
        );
        policy.owned_by_creator = false;
        assert_eq!(
            service
                .check_create_scope_of(rules, &row, &props, Some(&policy))
                .await,
            Err(refusal)
        );
        Ok(())
    }
}
