//! The owners a create form picks (`OwnerRuleAssignment.checkOwnersPickedOnCreate`), asked of
//! the record about to be created over a real PostgreSQL holding the Node release's schema
//! (`OU_TEST_PG_URL`; skipped without it unless `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{
    DbError, HookContext, InteractionProps, PermissionScope, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserPermission, UserTenantAccessPermission,
};
use ou_model_hooks::owner_picks::{check_owners_picked_on_create, OwnerPicks};
use ou_schema_ir::find_pg_table;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const USER: &str = "33333333-3333-4333-8333-333333333333";
const OTHER_USER: &str = "44444444-4444-4444-8444-444444444444";
const TEAM: &str = "55555555-5555-4555-8555-555555555555";
const LABEL: &str = "c3c3c3c3-0000-4000-8000-000000000001";
const API_KEY: &str = "d4d4d4d4-0000-4000-8000-000000000001";

/// An incident's owner tables.
const INCIDENT_OWNERS: OwnerPicks<'static> = OwnerPicks {
    owner_user_table: "IncidentOwnerUser",
    owner_team_table: "IncidentOwnerTeam",
    record_column: "incidentId",
};

/// A `PgService` over `pool`.
fn service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

/// `props` holding `grants` in the project, on a plan that has every feature.
fn holding(mut props: InteractionProps, grants: Vec<UserPermission>) -> InteractionProps {
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: grants,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A person of the project holding `grants`.
fn person(grants: Vec<UserPermission>) -> InteractionProps {
    holding(InteractionProps::for_user(USER, Some(PROJECT)), grants)
}

/// A grant scoped to the records the caller or `TEAM` owns.
fn owned(permission: &str) -> UserPermission {
    let mut grant = UserPermission::allow(permission).with_scope(PermissionScope::Owned);
    grant.team_id = Some(TEAM.to_string());
    grant
}

/// A create's misc data from JSON.
fn misc(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The incident about to be created.
fn incident() -> PgRow {
    misc(json!({"projectId": PROJECT, "title": "Checkout is down", "labels": [{"_id": LABEL}]}))
}

/// The check, asked as the Incident table's create hook asks it.
async fn check(
    service: &PgService,
    picks: OwnerPicks<'_>,
    misc_data_props: Value,
    props: &InteractionProps,
) -> Result<(), DbError> {
    let table = find_pg_table("Incident").ok_or_else(|| DbError::Database("no Incident".into()))?;
    let ctx = HookContext { service, table };
    check_owners_picked_on_create(ctx, picks, &incident(), &misc(misc_data_props), props).await
}

#[tokio::test]
async fn owners_picked_are_asked_only_of_a_person_or_a_key_and_only_when_picked() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool);
    let both = json!({"ownerUsers": [OTHER_USER], "ownerTeams": [TEAM]});
    // Nobody here may add owners, yet OneUptime and a master admin are not asked.
    let nobody = person(Vec::new());
    let mut master_admin = nobody.clone();
    master_admin.is_master_admin = true;
    check(
        &service,
        INCIDENT_OWNERS,
        both.clone(),
        &InteractionProps::root(),
    )
    .await?;
    check(&service, INCIDENT_OWNERS, both.clone(), &master_admin).await?;
    // Nor is a create that picks nobody: no list, an empty one, or one that is not a list.
    for picked in [
        json!({}),
        json!({"ownerUsers": [], "ownerTeams": []}),
        json!({"ownerUsers": OTHER_USER, "ownerTeams": null}),
    ] {
        check(&service, INCIDENT_OWNERS, picked, &nobody).await?;
    }
    // A pick of either kind is asked.
    for picked in [
        json!({"ownerUsers": [OTHER_USER]}),
        json!({"ownerTeams": [TEAM]}),
    ] {
        let refused = check(&service, INCIDENT_OWNERS, picked, &nobody).await;
        assert!(
            matches!(refused, Err(DbError::NotAuthorized(_))),
            "{refused:?}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn each_kind_picked_needs_its_owner_tables_create_permission() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool);
    // Adding people as owners, not teams.
    let people_only = person(vec![UserPermission::allow("CreateIncidentOwnerUser")]);
    check(
        &service,
        INCIDENT_OWNERS,
        json!({"ownerUsers": [OTHER_USER]}),
        &people_only,
    )
    .await?;
    let teams = check(
        &service,
        INCIDENT_OWNERS,
        json!({"ownerUsers": [OTHER_USER], "ownerTeams": [TEAM]}),
        &people_only,
    )
    .await;
    assert!(matches!(teams, Err(DbError::NotAuthorized(_))), "{teams:?}");
    // A member of the project adds either.
    let member = person(vec![UserPermission::allow("ProjectMember")]);
    check(
        &service,
        INCIDENT_OWNERS,
        json!({"ownerUsers": [OTHER_USER], "ownerTeams": [TEAM]}),
        &member,
    )
    .await?;
    // Asked in no project, the incident's own project is the owner rows' - which the caller
    // holds nothing in, as a request made in no project holds nothing.
    let mut in_no_project = member.clone();
    in_no_project.tenant_id = None;
    let refused = check(
        &service,
        INCIDENT_OWNERS,
        json!({"ownerUsers": [OTHER_USER]}),
        &in_no_project,
    )
    .await;
    assert!(refused.is_err(), "{refused:?}");
    // Nor do owner rows naming no project at all, for a record naming none either.
    let table = find_pg_table("Incident").ok_or("no Incident")?;
    let nameless = check_owners_picked_on_create(
        HookContext {
            service: &service,
            table,
        },
        INCIDENT_OWNERS,
        &misc(json!({"title": "Checkout is down"})),
        &misc(json!({"ownerUsers": [OTHER_USER]})),
        &in_no_project,
    )
    .await;
    assert!(nameless.is_err(), "{nameless:?}");
    // A kind's owner tables are named by the service that asks.
    let nowhere = OwnerPicks {
        owner_user_table: "Nowhere",
        ..INCIDENT_OWNERS
    };
    assert_eq!(
        check(
            &service,
            nowhere,
            json!({"ownerUsers": [OTHER_USER]}),
            &member
        )
        .await,
        Err(DbError::Database("No table is named Nowhere.".to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn an_owned_scoped_grant_adds_owners_only_to_a_record_its_creator_will_own() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool);
    let picked = json!({"ownerUsers": [OTHER_USER], "ownerTeams": [TEAM]});
    let grants = || {
        vec![
            owned("CreateIncidentOwnerUser"),
            owned("CreateIncidentOwnerTeam"),
        ]
    };
    // A person who creates an incident owns it, so their grants scoped to Owned reach it.
    check(&service, INCIDENT_OWNERS, picked.clone(), &person(grants())).await?;
    // A key owns nothing it creates: the incident is not one its grants reach.
    let key = holding(
        InteractionProps::for_api_key(PROJECT, API_KEY, Some("Deploys")),
        grants(),
    );
    assert_eq!(
        check(&service, INCIDENT_OWNERS, picked, &key).await,
        Err(DbError::NotAuthorized(
            "Your access lets you add owners only to the Incidents you or your teams own."
                .to_string()
        ))
    );
    Ok(())
}
