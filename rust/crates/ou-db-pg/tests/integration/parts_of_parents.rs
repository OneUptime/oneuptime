//! A create that names a parent and a part names a part of that parent (`parts_of_parents`):
//! whatever the table's hooks do, and of everybody but OneUptime and its server admins. What
//! people and programs are answered over the API is in `ou-model-hooks`' `over_the_api` tests.

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InMemoryPgExecutor, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "22222222-2222-4222-8222-222222222222";
const TEAM: &str = "33333333-3333-4333-8333-333333333333";
/// Two on-call policies, each with its one escalation rule.
const POLICY: &str = "44444444-4444-4444-8444-444444444441";
const RULE: &str = "44444444-4444-4444-8444-444444444442";
const OTHER_POLICY: &str = "55555555-5555-4555-8555-555555555551";
const OTHER_RULE: &str = "55555555-5555-4555-8555-555555555552";
const NO_RULE: &str = "66666666-6666-4666-8666-666666666666";

const PAGED: &str = "OnCallDutyPolicyEscalationRuleTeam";

fn table(name: &str) -> TestResult<&'static PgTableDescriptor> {
    Ok(find_pg_table(name).ok_or_else(|| format!("no table {name}"))?)
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A team that `rule` pages, named beside `policy`.
fn paged(policy: &str, rule: &str) -> PgRow {
    row(json!({
        "projectId": PROJECT,
        "onCallDutyPolicyId": policy,
        "onCallDutyPolicyEscalationRuleId": rule,
        "teamId": TEAM,
    }))
}

/// Somebody who may do everything in the project, asking in it.
fn owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(PERSON, Some(PROJECT));
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The project's two policies, over the given hooks.
fn world(hooks: PgHookRegistry) -> (Arc<InMemoryPgExecutor>, PgService) {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let seed = |table: &str, id: &str, policy: Option<&str>| {
        let mut seeded = row(json!({ "_id": id, "projectId": PROJECT, "name": id }));
        seeded.extend(policy.map(|policy| ("onCallDutyPolicyId".to_string(), json!(policy))));
        executor.seed_row(table, seeded);
    };
    seed("Team", TEAM, None);
    for (policy, rule) in [(POLICY, RULE), (OTHER_POLICY, OTHER_RULE)] {
        seed("OnCallDutyPolicy", policy, None);
        seed("OnCallDutyPolicyEscalationRule", rule, Some(policy));
    }
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    (executor.clone(), PgService::new(executor, config))
}

fn refused() -> Option<DbError> {
    let message = "The escalation rule is not available in this on-call policy.";
    Some(DbError::NotAuthorized(message.to_string()))
}

#[tokio::test]
async fn a_part_of_another_parent_is_refused_with_the_tables_hooks_or_without() -> TestResult {
    let (executor, service) = world(PgHookRegistry::new());
    let paging = table(PAGED)?;
    let unhooked = InteractionProps {
        ignore_hooks: true,
        ..owner()
    };
    for by in [owner(), unhooked] {
        for (policy, rule) in [(POLICY, OTHER_RULE), (OTHER_POLICY, RULE)] {
            let created = service.create(paging, paged(policy, rule), &by, vec![]);
            assert_eq!(created.await.err(), refused(), "{policy} {rule}");
            let weighed = service.check_caller_may_create(paging, paged(policy, rule), &by);
            assert_eq!(weighed.await.err(), refused(), "{policy} {rule}");
        }
        // A rule there is not is no policy's.
        let created = service.create(paging, paged(POLICY, NO_RULE), &by, vec![]);
        assert!(created.await.is_err());
    }
    assert!(executor.all_rows(PAGED).is_empty());

    service
        .check_caller_may_create(paging, paged(POLICY, RULE), &owner())
        .await?;
    service
        .create(paging, paged(POLICY, RULE), &owner(), vec![])
        .await?;
    assert_eq!(executor.all_rows(PAGED).len(), 1);

    // Asked in no project, nothing is created.
    let nowhere = InteractionProps {
        tenant_id: None,
        ..owner()
    };
    let created = service.create(paging, paged(POLICY, RULE), &nowhere, vec![]);
    assert!(created.await.is_err());
    assert_eq!(executor.all_rows(PAGED).len(), 1);
    Ok(())
}

/// Hooks that put what they are asked about on another rule, as named.
struct MovesTo {
    policy: &'static str,
    rule: &'static str,
}

#[async_trait]
impl ModelHooks for MovesTo {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by.data.extend(paged(self.policy, self.rule));
        Ok(OnCreate::new(create_by))
    }
}

#[tokio::test]
async fn what_the_hooks_name_is_held_to_the_same() -> TestResult {
    for (policy, rule, expected) in [
        (POLICY, OTHER_RULE, refused()),
        (OTHER_POLICY, OTHER_RULE, None),
    ] {
        let mut hooks = PgHookRegistry::new();
        hooks.register(PAGED, Arc::new(MovesTo { policy, rule }))?;
        let (executor, service) = world(hooks);
        let created = service
            .create(table(PAGED)?, paged(POLICY, RULE), &owner(), vec![])
            .await;
        let stored: Vec<Value> = executor
            .all_rows(PAGED)
            .iter()
            .map(|row| row["onCallDutyPolicyEscalationRuleId"].clone())
            .collect();
        match expected {
            Some(_) => assert!(stored.is_empty()),
            None => assert_eq!(stored, [json!(rule)]),
        }
        assert_eq!(created.err(), expected);
    }
    Ok(())
}

#[tokio::test]
async fn oneuptime_and_its_server_admins_are_not_asked() -> TestResult {
    let (executor, service) = world(PgHookRegistry::new());
    let admin = InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::master_admin(Some(PERSON))
    };
    for by in [InteractionProps::root(), admin] {
        let data = paged(POLICY, OTHER_RULE);
        service.create(table(PAGED)?, data, &by, vec![]).await?;
    }
    assert_eq!(executor.all_rows(PAGED).len(), 2);
    Ok(())
}
