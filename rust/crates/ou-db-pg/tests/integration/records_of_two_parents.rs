//! A user override is on an on-call policy, on an on-call schedule, or on neither, for the whole
//! project (#16273). Who reads one, and who adds, changes or deletes it, goes by the record it is
//! on: over the in-memory executor, and over a real PostgreSQL (`OU_TEST_PG_URL`).
//!
//! - One on a policy is read by whoever reads the policy, one on a schedule by whoever reads the
//!   schedule, and one on neither by whoever reads every policy.
//! - A grant, or a block, limited to labels weighs the labels of the one it is on.
//! - A grant limited to owners writes those on a policy or a schedule its holder owns. It reads
//!   those of any schedule, as it reads any schedule.

use ou_db_pg::{
    DbError, InMemoryPgExecutor, InteractionProps, PermissionScope, PgExecutor, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Map, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "3f000000-0000-4000-8000-000000000001";
const PERSON: &str = "3f000000-0000-4000-8000-000000000002";
const TEAM: &str = "3f000000-0000-4000-8000-000000000003";
const PAYMENTS: &str = "3f000000-0000-4000-8000-000000000004";
const SEARCH: &str = "3f000000-0000-4000-8000-000000000005";
/// Of each kind: one labelled Payments, and one labelled Search, which the person's team owns.
const PAYMENTS_POLICY: &str = "3f000000-0000-4000-8000-000000000011";
const SEARCH_POLICY: &str = "3f000000-0000-4000-8000-000000000012";
const PAYMENTS_SCHEDULE: &str = "3f000000-0000-4000-8000-000000000021";
const SEARCH_SCHEDULE: &str = "3f000000-0000-4000-8000-000000000022";

/// Where an override is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum On {
    PaymentsPolicy,
    SearchPolicy,
    PaymentsSchedule,
    SearchSchedule,
    Everything,
}

use On::{Everything, PaymentsPolicy, PaymentsSchedule, SearchPolicy, SearchSchedule};

impl On {
    const ALL: [Self; 5] = [
        PaymentsPolicy,
        SearchPolicy,
        PaymentsSchedule,
        SearchSchedule,
        Everything,
    ];

    /// The override that is there.
    fn id(self) -> &'static str {
        match self {
            PaymentsPolicy => "3f000000-0000-4000-8000-000000000031",
            SearchPolicy => "3f000000-0000-4000-8000-000000000032",
            PaymentsSchedule => "3f000000-0000-4000-8000-000000000033",
            SearchSchedule => "3f000000-0000-4000-8000-000000000034",
            Everything => "3f000000-0000-4000-8000-000000000035",
        }
    }

    /// The policy it is on, and the schedule.
    fn parents(self) -> (Option<&'static str>, Option<&'static str>) {
        match self {
            PaymentsPolicy => (Some(PAYMENTS_POLICY), None),
            SearchPolicy => (Some(SEARCH_POLICY), None),
            PaymentsSchedule => (None, Some(PAYMENTS_SCHEDULE)),
            SearchSchedule => (None, Some(SEARCH_SCHEDULE)),
            Everything => (None, None),
        }
    }

    /// An override there, as a create sends one.
    fn data(self) -> PgRow {
        let (policy, schedule) = self.parents();
        row(json!({
            "projectId": PROJECT,
            "onCallDutyPolicyId": policy,
            "onCallDutyPolicyScheduleId": schedule,
            "overrideUserId": PERSON,
            "startsAt": "2026-01-01T09:00:00.000Z",
            "endsAt": "2026-01-02T09:00:00.000Z",
        }))
    }
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn overrides() -> Result<&'static PgTableDescriptor, String> {
    table("OnCallDutyPolicyUserOverride")
}

const READ: &str = "ReadOnCallDutyPolicyUserOverride";
const CREATE: &str = "CreateOnCallDutyPolicyUserOverride";
const EDIT: &str = "EditOnCallDutyPolicyUserOverride";
const DELETE: &str = "DeleteOnCallDutyPolicyUserOverride";
const READ_POLICIES: &str = "ReadProjectOnCallDutyPolicy";
const READ_SCHEDULES: &str = "ReadProjectOnCallDutyPolicySchedule";

/// A grant of `permission` given by the person's team.
fn grant(permission: &str) -> UserPermission {
    UserPermission::allow(permission).with_team(TEAM, Some("SRE"))
}

/// The same, on what is labelled Payments.
fn on_payments(permission: &str) -> UserPermission {
    grant(permission).with_labels([PAYMENTS])
}

/// The same, on what its holder or their team owns.
fn owned(permission: &str) -> UserPermission {
    grant(permission).with_scope(PermissionScope::Owned)
}

/// A block of `permission` on what is labelled Payments.
fn not_payments(permission: &str) -> UserPermission {
    UserPermission::block(permission)
        .with_labels([PAYMENTS])
        .with_team(TEAM, Some("SRE"))
}

fn person(permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(PERSON, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// The policies, the schedules and an override on each, and on none.
async fn seed(service: &PgService) -> TestResult {
    let mut root = InteractionProps::root();
    root.ignore_hooks = true;
    let create = async |name: &str, data: Value| -> TestResult {
        service
            .create(table(name)?, row(data), &root, Vec::new())
            .await?;
        Ok(())
    };
    create(
        "Project",
        json!({ "_id": PROJECT, "name": "Acme", "slug": "acme" }),
    )
    .await?;
    create(
        "User",
        json!({ "_id": PERSON, "email": "ada@example.com", "slug": "ada" }),
    )
    .await?;
    create(
        "Team",
        json!({ "_id": TEAM, "projectId": PROJECT, "name": "SRE", "slug": "sre" }),
    )
    .await?;
    create(
        "TeamMember",
        json!({ "projectId": PROJECT, "teamId": TEAM, "userId": PERSON, "hasAcceptedInvitation": true }),
    )
    .await?;
    for (label, name) in [(PAYMENTS, "Payments"), (SEARCH, "Search")] {
        create(
            "Label",
            json!({ "_id": label, "projectId": PROJECT, "name": name, "slug": name, "color": "#000000" }),
        )
        .await?;
    }
    for (kind, key, [payments, search]) in [
        (
            "OnCallDutyPolicy",
            "onCallDutyPolicyId",
            [PAYMENTS_POLICY, SEARCH_POLICY],
        ),
        (
            "OnCallDutyPolicySchedule",
            "onCallDutyPolicyScheduleId",
            [PAYMENTS_SCHEDULE, SEARCH_SCHEDULE],
        ),
    ] {
        for (id, label) in [(payments, PAYMENTS), (search, SEARCH)] {
            create(
                kind,
                json!({ "_id": id, "projectId": PROJECT, "name": id, "slug": id, "labels": [label] }),
            )
            .await?;
        }
        create(
            &format!("{kind}OwnerTeam"),
            json!({ "projectId": PROJECT, key: search, "teamId": TEAM }),
        )
        .await?;
    }
    for on in On::ALL {
        let mut data = on.data();
        data.insert("_id".to_string(), json!(on.id()));
        create("OnCallDutyPolicyUserOverride", Value::Object(data)).await?;
    }
    Ok(())
}

/// The overrides that `props` reads.
async fn read_by(service: &PgService, props: &InteractionProps) -> TestResult<Vec<On>> {
    let mut select = Map::new();
    select.insert("_id".to_string(), json!(true));
    let found = service
        .find_by(
            overrides()?,
            Map::new(),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?;
    let ids: Vec<&str> = found
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str))
        .collect();
    let read: Vec<On> = On::ALL
        .into_iter()
        .filter(|on| ids.contains(&on.id()))
        .collect();
    let counted = service
        .count_by(overrides()?, Map::new(), None, props, false)
        .await?;
    assert_eq!(usize::try_from(counted.count)?, read.len(), "{read:?}");
    Ok(read)
}

/// The overrides that `props` may change: each is changed to what it is.
async fn changed_by(service: &PgService, props: &InteractionProps) -> TestResult<Vec<On>> {
    let mut changed = Vec::new();
    for on in On::ALL {
        let id = Uuid::parse_str(on.id())?;
        let data = row(json!({ "endsAt": "2026-01-02T09:00:00.000Z" }));
        let written = service
            .update_one_by_id(overrides()?, id, data, None, props)
            .await;
        if written.is_ok_and(|rows| rows == 1) {
            changed.push(on);
        }
    }
    Ok(changed)
}

/// Where `props` may add an override, asked as an add asks.
async fn added_by(service: &PgService, props: &InteractionProps) -> TestResult<Vec<On>> {
    let mut added = Vec::new();
    for on in On::ALL {
        if refusal_of(service, on, props).await?.is_none() {
            added.push(on);
        }
    }
    Ok(added)
}

/// Why `props` may not add an override there.
async fn refusal_of(
    service: &PgService,
    on: On,
    props: &InteractionProps,
) -> TestResult<Option<DbError>> {
    Ok(service
        .check_caller_may_create(overrides()?, on.data(), props)
        .await
        .err())
}

async fn scenario(service: &PgService) -> TestResult {
    seed(service).await?;
    an_override_is_read_through_what_it_is_on(service).await?;
    one_is_added_and_changed_where_its_writer_may(service).await?;
    a_refusal_names_what_the_override_was_to_be_on(service).await
}

async fn an_override_is_read_through_what_it_is_on(service: &PgService) -> TestResult {
    for (says, permissions, read) in [
        (
            "every policy and schedule",
            vec![grant(READ), grant(READ_POLICIES), grant(READ_SCHEDULES)],
            On::ALL.to_vec(),
        ),
        (
            "no schedule",
            vec![grant(READ), grant(READ_POLICIES)],
            vec![PaymentsPolicy, SearchPolicy, Everything],
        ),
        (
            "the policies labelled Payments, and every schedule",
            vec![
                grant(READ),
                on_payments(READ_POLICIES),
                grant(READ_SCHEDULES),
            ],
            vec![PaymentsPolicy, PaymentsSchedule, SearchSchedule],
        ),
        (
            "every policy, and the schedules labelled Payments",
            vec![
                grant(READ),
                grant(READ_POLICIES),
                on_payments(READ_SCHEDULES),
            ],
            vec![PaymentsPolicy, SearchPolicy, PaymentsSchedule, Everything],
        ),
        (
            "both, labelled Payments",
            vec![
                grant(READ),
                on_payments(READ_POLICIES),
                on_payments(READ_SCHEDULES),
            ],
            vec![PaymentsPolicy, PaymentsSchedule],
        ),
        (
            "every one, but no schedule labelled Payments",
            vec![
                grant(READ),
                grant(READ_POLICIES),
                grant(READ_SCHEDULES),
                not_payments(READ_SCHEDULES),
            ],
            vec![PaymentsPolicy, SearchPolicy, SearchSchedule, Everything],
        ),
        (
            "every one, but no schedule",
            vec![
                grant(READ),
                grant(READ_POLICIES),
                grant(READ_SCHEDULES),
                UserPermission::block(READ_SCHEDULES).with_team(TEAM, Some("SRE")),
            ],
            vec![PaymentsPolicy, SearchPolicy, Everything],
        ),
        (
            "the overrides on what is labelled Payments, and those on nothing with labels",
            vec![
                on_payments(READ),
                grant(READ_POLICIES),
                grant(READ_SCHEDULES),
            ],
            vec![PaymentsPolicy, PaymentsSchedule, Everything],
        ),
        (
            "the overrides on what is not labelled Payments",
            vec![
                grant(READ),
                not_payments(READ),
                grant(READ_POLICIES),
                grant(READ_SCHEDULES),
            ],
            vec![SearchPolicy, SearchSchedule, Everything],
        ),
        (
            "the overrides on what the team owns, and those of any schedule",
            vec![owned(READ), grant(READ_POLICIES), grant(READ_SCHEDULES)],
            vec![SearchPolicy, PaymentsSchedule, SearchSchedule],
        ),
        (
            "the overrides on what the team owns, and no schedule",
            vec![owned(READ), grant(READ_POLICIES)],
            vec![SearchPolicy],
        ),
    ] {
        let props = person(permissions);
        assert_eq!(read_by(service, &props).await?, read, "{says}");
    }
    Ok(())
}

async fn one_is_added_and_changed_where_its_writer_may(service: &PgService) -> TestResult {
    let reads = || vec![grant(READ), grant(READ_POLICIES), grant(READ_SCHEDULES)];
    for (says, writes, places) in [
        ("everywhere", [grant(CREATE), grant(EDIT)], On::ALL.to_vec()),
        (
            "on what is labelled Payments, and on nothing with labels",
            [on_payments(CREATE), on_payments(EDIT)],
            vec![PaymentsPolicy, PaymentsSchedule, Everything],
        ),
        (
            "on what the team owns",
            [owned(CREATE), owned(EDIT)],
            vec![SearchPolicy, SearchSchedule],
        ),
    ] {
        let mut permissions = reads();
        permissions.extend(writes);
        let props = person(permissions);
        assert_eq!(added_by(service, &props).await?, places, "added {says}");
        assert_eq!(changed_by(service, &props).await?, places, "changed {says}");
    }

    // A block on what is labelled Payments leaves the rest.
    let mut permissions = reads();
    permissions.extend([
        grant(CREATE),
        grant(EDIT),
        not_payments(CREATE),
        not_payments(EDIT),
    ]);
    let props = person(permissions);
    let rest = [SearchPolicy, SearchSchedule, Everything];
    assert_eq!(added_by(service, &props).await?, rest);
    assert_eq!(changed_by(service, &props).await?, rest);

    // Nobody puts one on what they may not read, and one on neither takes every policy.
    let props = person(vec![
        grant(READ),
        on_payments(READ_POLICIES),
        on_payments(READ_SCHEDULES),
        grant(CREATE),
        grant(EDIT),
    ]);
    let payments = [PaymentsPolicy, PaymentsSchedule];
    assert_eq!(added_by(service, &props).await?, payments);
    assert_eq!(changed_by(service, &props).await?, payments);

    // Who may read no schedule puts none on one, and changes none that is.
    let props = person(vec![
        grant(READ),
        grant(READ_POLICIES),
        grant(CREATE),
        grant(EDIT),
    ]);
    let no_schedule = [PaymentsPolicy, SearchPolicy, Everything];
    assert_eq!(added_by(service, &props).await?, no_schedule);
    assert_eq!(changed_by(service, &props).await?, no_schedule);

    // Each is deleted where it may be, and is gone for everybody.
    let mut permissions = reads();
    permissions.push(owned(DELETE));
    let owner = person(permissions);
    for on in On::ALL {
        let deleted = service
            .delete_one_by_id(overrides()?, Uuid::parse_str(on.id())?, false, &owner)
            .await;
        assert_eq!(
            deleted.is_ok_and(|rows| rows == 1),
            matches!(on, SearchPolicy | SearchSchedule),
            "{on:?}"
        );
    }
    assert_eq!(
        read_by(service, &person(reads())).await?,
        [PaymentsPolicy, PaymentsSchedule, Everything]
    );
    Ok(())
}

async fn a_refusal_names_what_the_override_was_to_be_on(service: &PgService) -> TestResult {
    let reads = || vec![grant(READ), grant(READ_POLICIES), grant(READ_SCHEDULES)];
    let mut only_owned = reads();
    only_owned.push(owned(CREATE));
    let only_owned = person(only_owned);
    for (on, kind) in [
        (PaymentsSchedule, "On-Call Schedules"),
        (PaymentsPolicy, "On-Call Policies"),
    ] {
        let said = refusal_of(service, on, &only_owned)
            .await?
            .ok_or("not refused")?
            .to_string();
        assert!(
            said.contains(&format!("the {kind} you or your teams own")),
            "{on:?}: {said}"
        );
    }
    let no_schedule = person(vec![grant(READ), grant(READ_POLICIES), grant(CREATE)]);
    let said = refusal_of(service, PaymentsSchedule, &no_schedule)
        .await?
        .ok_or("not refused")?
        .to_string();
    assert!(
        said.contains("It is read through its On-Call Schedule, and you need one of these permissions to read On-Call Schedules: "),
        "{said}"
    );
    let some_of_each = person(vec![
        grant(READ),
        on_payments(READ_POLICIES),
        on_payments(READ_SCHEDULES),
        grant(CREATE),
    ]);
    assert_eq!(
        refusal_of(service, Everything, &some_of_each).await?,
        Some(DbError::NotAuthorized(
            "A User Override you create must belong to an On-Call Policy or an On-Call Schedule you can read: your access to On-Call Policies covers only some of them."
                .to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn an_override_goes_by_the_policy_or_the_schedule_it_is_on_in_memory() -> TestResult {
    let executor: Arc<dyn PgExecutor> = Arc::new(InMemoryPgExecutor::new());
    scenario(&PgService::new(executor, PgServiceConfig::default())).await
}

#[tokio::test]
async fn an_override_goes_by_the_policy_or_the_schedule_it_is_on_in_postgres() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let executor: Arc<dyn PgExecutor> = Arc::new(SqlxPgExecutor::new(pool, None));
    scenario(&PgService::new(executor, PgServiceConfig::default())).await
}
