//! A write that names a parent and a part names a part of that parent (`parts_of_parents`):
//! whatever the table's hooks do, and of everybody but OneUptime and its server admins. What
//! people and programs are answered over the API is in `ou-model-hooks`' `over_the_api` tests.

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InMemoryPgExecutor, InteractionProps, ModelHooks, OnCreate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, UpdateBy, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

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
/// Two status pages, each with its one group.
const PAGE: &str = "77777777-7777-4777-8777-777777777771";
const GROUP: &str = "77777777-7777-4777-8777-777777777772";
const OTHER_PAGE: &str = "88888888-8888-4888-8888-888888888881";
const OTHER_GROUP: &str = "88888888-8888-4888-8888-888888888882";

const PAGED: &str = "OnCallDutyPolicyEscalationRuleTeam";
const RESOURCE: &str = "StatusPageResource";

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

/// The project's two policies and its two status pages, over the given hooks.
fn world(hooks: PgHookRegistry) -> (Arc<InMemoryPgExecutor>, PgService) {
    let executor = Arc::new(InMemoryPgExecutor::new());
    let seed = |table: &str, id: &str, parent: Value| {
        let mut seeded = row(json!({ "_id": id, "projectId": PROJECT, "name": id }));
        seeded.extend(row(parent));
        executor.seed_row(table, seeded);
    };
    seed("Team", TEAM, json!({}));
    for (policy, rule) in [(POLICY, RULE), (OTHER_POLICY, OTHER_RULE)] {
        seed("OnCallDutyPolicy", policy, json!({}));
        let of_policy = json!({ "onCallDutyPolicyId": policy });
        seed("OnCallDutyPolicyEscalationRule", rule, of_policy);
        seed("IncomingCallPolicy", policy, json!({}));
        let of_policy = json!({ "incomingCallPolicyId": policy });
        seed("IncomingCallPolicyEscalationRule", rule, of_policy);
    }
    for (page, group) in [(PAGE, GROUP), (OTHER_PAGE, OTHER_GROUP)] {
        seed("StatusPage", page, json!({}));
        seed("StatusPageGroup", group, json!({ "statusPageId": page }));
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

/// Hooks that name other records than a create does.
struct Names(PgRow);

#[async_trait]
impl ModelHooks for Names {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        create_by.data.extend(self.0.clone());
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
        hooks.register(PAGED, Arc::new(Names(paged(policy, rule))))?;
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

/// An attempt to reach somebody is of the policy whose number took the call, whatever it names:
/// its rule is held to that one.
#[tokio::test]
async fn a_part_goes_with_the_parent_that_the_hooks_name() -> TestResult {
    const ATTEMPT: &str = "IncomingCallLogItem";
    for (rule, is_allowed) in [(RULE, true), (OTHER_RULE, false)] {
        let called = row(json!({ "incomingCallPolicyId": POLICY }));
        let mut hooks = PgHookRegistry::new();
        hooks.register(ATTEMPT, Arc::new(Names(called)))?;
        let (executor, service) = world(hooks);
        let attempt = row(json!({
            "projectId": PROJECT,
            "incomingCallLogId": NO_RULE,
            "incomingCallPolicyId": OTHER_POLICY,
            "incomingCallPolicyEscalationRuleId": rule,
            "isAnswered": false,
            "status": "Initiated",
        }));
        executor.seed_row(
            "IncomingCallLog",
            row(json!({ "_id": NO_RULE, "projectId": PROJECT, "incomingCallPolicyId": POLICY })),
        );
        let created = service
            .create(table(ATTEMPT)?, attempt, &owner(), vec![])
            .await;
        let message = "The escalation rule is not available in this incoming call policy.";
        let refused = (!is_allowed).then(|| DbError::NotAuthorized(message.to_string()));
        assert_eq!(created.err(), refused, "{rule}");
        assert_eq!(
            executor.all_rows(ATTEMPT).len(),
            usize::from(is_allowed),
            "{rule}"
        );
    }
    Ok(())
}

/// A resource of `page` in `group`, as it is stored.
fn seed_resource(executor: &InMemoryPgExecutor, page: &str, group: Option<&str>) -> Uuid {
    let id = Uuid::new_v4();
    let resource = json!({
        "_id": id,
        "projectId": PROJECT,
        "statusPageId": page,
        "statusPageGroupId": group,
        "displayName": "Checkout",
    });
    executor.seed_row(RESOURCE, row(resource));
    id
}

/// What is stored of the resource `id`: its name and its group.
fn stored(executor: &InMemoryPgExecutor, id: Uuid) -> Option<(Value, Value)> {
    let of_resource = |row: &PgRow| row["_id"] == json!(id);
    let found = executor.all_rows(RESOURCE).into_iter().find(of_resource)?;
    let column = |column: &str| found.get(column).cloned().unwrap_or_default();
    Some((column("displayName"), column("statusPageGroupId")))
}

#[tokio::test]
async fn a_row_is_changed_to_a_part_of_its_own_parent() -> TestResult {
    let (executor, service) = world(PgHookRegistry::new());
    let resources = table(RESOURCE)?;
    let message = "The group this resource is put in belongs to a different status page. Pick a group on the status page the resource is on.";
    let refused = DbError::NotAuthorized(message.to_string());
    let unhooked = InteractionProps {
        ignore_hooks: true,
        ..owner()
    };
    let name = json!("Checkout");
    for by in [owner(), unhooked] {
        let change =
            |id: Uuid, data: Value| service.update_one_by_id(resources, id, row(data), None, &by);
        let id = seed_resource(&executor, PAGE, None);
        let theirs = json!({ "statusPageGroupId": OTHER_GROUP });
        assert_eq!(change(id, theirs.clone()).await, Err(refused.clone()));
        assert_eq!(stored(&executor, id), Some((name.clone(), Value::Null)));
        let own = json!({ "statusPageGroupId": GROUP });
        assert_eq!(change(id, own).await?, 1);
        assert_eq!(stored(&executor, id), Some((name.clone(), json!(GROUP))));

        // One in another page's group already is changed otherwise, saved as it is, and taken
        // out - and then it does not go back.
        let id = seed_resource(&executor, PAGE, Some(OTHER_GROUP));
        let renamed = json!("Payments");
        for (data, group) in [
            (json!({ "displayName": renamed }), json!(OTHER_GROUP)),
            (
                json!({ "displayName": renamed, "statusPageGroupId": OTHER_GROUP }),
                json!(OTHER_GROUP),
            ),
            (json!({ "statusPageGroupId": null }), Value::Null),
        ] {
            assert_eq!(change(id, data.clone()).await?, 1, "{data}");
            assert_eq!(stored(&executor, id), Some((renamed.clone(), group)));
        }
        assert_eq!(change(id, theirs).await, Err(refused.clone()));

        // Several at once, of which one is on another page: none is changed.
        let (first, second) = (
            seed_resource(&executor, PAGE, None),
            seed_resource(&executor, OTHER_PAGE, None),
        );
        let both = row(json!({ "_id": { "_type": "Includes", "value": [first, second] } }));
        let data = row(json!({ "statusPageGroupId": GROUP }));
        let update = UpdateBy::new(both, data, by.clone());
        assert_eq!(
            service.update_by(resources, update).await,
            Err(refused.clone())
        );
        for id in [first, second] {
            assert_eq!(stored(&executor, id), Some((name.clone(), Value::Null)));
        }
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
        let id = seed_resource(&executor, PAGE, None);
        let data = row(json!({ "statusPageGroupId": OTHER_GROUP }));
        let changed = service.update_one_by_id(table(RESOURCE)?, id, data, None, &by);
        assert_eq!(changed.await?, 1);
    }
    assert_eq!(executor.all_rows(PAGED).len(), 2);
    Ok(())
}
