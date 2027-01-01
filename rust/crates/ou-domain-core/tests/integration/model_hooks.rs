//! The hooks this crate registers (`ou_domain_core::hooks`), run by a
//! `PgService` over a database copied from Node's baseline, as the server
//! runs them: the files, projects and saved views a caller is handed are
//! the ones Node's services hand them, and what a caller may not write of
//! files and saved views is refused as Node's services refuse it.

use crate::recorded_recharges::{Asked, RecordedRecharges};
use chrono::{Duration as ChronoDuration, Utc};
use ou_auth::sso_hooks::{
    register_sso_model_hooks, NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE,
    REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE,
};
use ou_billing::{
    BillingError, BillingProvider, BillingSettings, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, ProductType, SubscribeToMeteredPlan,
    SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus,
    SubscriptionStatusPage, Trial,
};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::enterprise_features::EnterpriseFeatures;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, CreateBy, DbError, HookRegistryError,
    InteractionProps, PermissionRefreshRelay, PermissionScope, PgHookRegistry, PgRow, PgService,
    PgServiceConfig, PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::billing_projects::DIRECT_PLAN_UPDATE_REFUSED_MESSAGE;
use ou_domain_core::hooks::{
    register_model_hooks, register_model_hooks_with_billing, register_model_hooks_with_deps,
    register_model_hooks_with_relays, CoreHookDeps, ProjectBillingConfig, ProjectHooks,
    FILE_DELETE_REFUSED_MESSAGE, FILE_UPDATE_REFUSED_MESSAGE, TEAM_MEMBER_ALREADY_INVITED_MESSAGE,
    VIEW_DELETE_REFUSED_MESSAGE, VIEW_EDIT_REFUSED_MESSAGE, VIEW_SHARE_REFUSED_MESSAGE,
};
use ou_domain_core::monitors_probes::{
    MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE, MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE,
};
use ou_domain_core::probe_pending_work;
use ou_notifications::sms_or_call_auto_recharge::AutoRechargeChange;
use ou_telemetry::auth::{BatchCount, BudgetSignal};
use ou_telemetry::PgValkeyBudgetGate;
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// The project's owner.
const ADA: &str = "44444444-4444-4444-8444-444444444444";
/// Another of its people.
const BO: &str = "55555555-5555-4555-8555-555555555555";
const API_KEY: &str = "66666666-6666-4666-8666-666666666666";

/// Ada's view.
const MINE: &str = "a1000000-0000-4000-8000-000000000001";
/// One of Bo's.
const THEIRS: &str = "a1000000-0000-4000-8000-000000000002";
/// One of Bo's, shared with the project.
const SHARED: &str = "a1000000-0000-4000-8000-000000000003";
/// One of Bo's, whose facets say it is shared with something but `true`.
const SAID_TO_BE_SHARED: &str = "a1000000-0000-4000-8000-000000000004";

/// A database copied from Node's baseline, holding the project and its
/// people.
async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    for (id, email) in [(ADA, "ada@example.com"), (BO, "bo@example.com")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, $2, $2)"#,
        )
        .bind(id)
        .bind(email)
        .execute(&pool)
        .await?;
    }
    Ok(Some((database, pool)))
}

/// A `PgService` on `pool` that runs this crate's hooks.
fn service(pool: &PgPool) -> Result<PgService, HookRegistryError> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// An object from JSON.
fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// The project's permissions `ProjectOwner` gives, on a plan that has all.
fn as_owner(mut props: InteractionProps) -> InteractionProps {
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("ProjectOwner")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// `user`, signed in to the project, holding `permissions` there.
fn person(user: &str, permissions: &[&str]) -> InteractionProps {
    let mut props = owner(user);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .copied()
                .map(UserPermission::allow)
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// `user`, signed in to the project they own.
fn owner(user: &str) -> InteractionProps {
    let mut props = as_owner(InteractionProps::for_user(user, Some(PROJECT)));
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: Vec::new(),
    });
    props
}

/// A master admin, asking about the project, who belongs to no project.
fn master_admin() -> InteractionProps {
    let mut props = InteractionProps::for_user(ADA, Some(PROJECT));
    props.is_master_admin = true;
    props
}

/// The project's API key, which may do what its owner may.
fn api_key() -> InteractionProps {
    as_owner(InteractionProps::for_api_key(
        PROJECT,
        API_KEY,
        None::<&str>,
    ))
}

/// What `props` reads of `table`'s rows `query` matches, by name.
async fn read(
    service: &PgService,
    table: &str,
    query: Value,
    select: Option<Value>,
    props: &InteractionProps,
) -> Result<Vec<PgRow>, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table(table).ok_or("no such table")?;
    let select = select.map(object);
    let sort = object(json!({ "name": "ASC" }));
    Ok(service
        .find_by(
            table,
            object(query),
            select.as_ref(),
            Some(&sort),
            0,
            100,
            props,
            false,
        )
        .await?
        .rows)
}

/// The names of `rows`.
fn names(rows: &[PgRow]) -> Vec<&str> {
    rows.iter()
        .filter_map(|row| row.get("name").and_then(Value::as_str))
        .collect()
}

/// `props`'s create of a row of `table`, and what it answered.
async fn create(
    service: &PgService,
    table: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Result<(), DbError>, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table(table).ok_or("no such table")?;
    Ok(service
        .create(table, object(data), props, Vec::new())
        .await
        .map(|_| ()))
}

/// `props`'s update of `table`'s row `id` with `data`, and what it
/// answered: how many rows it changed.
async fn update(
    service: &PgService,
    table: &str,
    id: &str,
    data: Value,
    props: &InteractionProps,
) -> Result<Result<u64, DbError>, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table(table).ok_or("no such table")?;
    let id = Uuid::parse_str(id)?;
    Ok(service
        .update_one_by_id(table, id, object(data), None, props)
        .await)
}

/// `props`'s delete of `table`'s row `id`, and what it answered: how many
/// rows it deleted.
async fn delete(
    service: &PgService,
    table: &str,
    id: &str,
    props: &InteractionProps,
) -> Result<Result<u64, DbError>, Box<dyn std::error::Error>> {
    let table = ou_db_pg::metadata::find_table(table).ok_or("no such table")?;
    let id = Uuid::parse_str(id)?;
    Ok(service.delete_one_by_id(table, id, false, props).await)
}

/// A refusal in Node's `message`.
fn refused<T>(message: &str) -> Result<T, DbError> {
    Err(DbError::NotAuthorized(message.to_string()))
}

/// Ada's view; Bo's, one of them shared with the project; and one of Bo's
/// whose facets say it is shared with something but `true`.
async fn insert_views(pool: &PgPool) -> Result<(), sqlx::Error> {
    for (id, name, made_by, facets) in [
        (MINE, "a mine", ADA, None),
        (THEIRS, "b theirs", BO, Some(json!({ "status": ["open"] }))),
        (
            SHARED,
            "c shared",
            BO,
            Some(json!({ "_isSharedWithProject": true })),
        ),
        (
            SAID_TO_BE_SHARED,
            "d said to be shared",
            BO,
            Some(json!({ "_isSharedWithProject": "true" })),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "TableView" ("_id", "version", "projectId", "name", "tableId", "query",
               "sort", "itemsOnPage", "createdByUserId", "facets")
               VALUES ($1::uuid, 1, $2::uuid, $3, 'incidents', '{}', '{}', 10, $4::uuid, $5::jsonb)"#,
        )
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .bind(made_by)
        .bind(facets.map(|facets| facets.to_string()))
        .execute(pool)
        .await?;
    }
    Ok(())
}

/// The views not deleted, by name, as they are stored.
async fn stored_views(pool: &PgPool) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "name" FROM "TableView" WHERE "deletedAt" IS NULL ORDER BY "name""#,
    )
    .fetch_all(pool)
    .await
}

#[test]
fn the_hooks_of_files_projects_and_views_register_once() -> Result<(), HookRegistryError> {
    let mut registry = PgHookRegistry::new();
    register_model_hooks(&mut registry)?;
    assert_eq!(
        registry.table_names(),
        [
            "AIAgent",
            "AuditLogExport",
            "BackupRun",
            "CloudBudget",
            "CloudConnection",
            "CloudCostGroup",
            "CloudCostView",
            "CustomNotificationChannel",
            "DataCheck",
            "DataReconciliation",
            "DatabaseServerEndpoint",
            "DeviceManagementConnection",
            "File",
            "Incident",
            "IncomingRequestSecret",
            "Monitor",
            "MonitorGroup",
            "MonitorProbe",
            "MonitorStatusTimeline",
            "MonitorTemplate",
            "NetworkControllerConnection",
            "NetworkDeviceDiscoveryScan",
            "NetworkDeviceOidTemplate",
            "NetworkSite",
            "NetworkSiteType",
            "NetworkSnmpCredentialProfile",
            "OnCallDutyPolicy",
            "OpenStackProjectNotice",
            "Probe",
            "Project",
            "ProjectCallSMSConfig",
            "ProjectMilestone",
            "ProjectSMTPConfig",
            "StatusPage",
            "TableView",
            "TeamMember",
            "TeamPermission",
            "User",
            "UserNotificationRule",
            "UserPush",
            "VideoCallConnection",
        ]
    );
    assert_eq!(
        register_model_hooks(&mut registry),
        Err(HookRegistryError::AlreadyRegistered("File"))
    );
    Ok(())
}

/// Whoever is not OneUptime itself - a master admin too - is handed public
/// files only, whatever the query asks; OneUptime itself, every file.
#[tokio::test]
async fn only_oneuptime_itself_reads_files_that_are_not_public() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    for (id, name, is_public) in [
        ("f0000000-0000-4000-8000-000000000001", "logo.png", true),
        ("f0000000-0000-4000-8000-000000000002", "export.png", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "name", "file", "fileType", "slug", "isPublic")
               VALUES ($1::uuid, 1, $2, $3, 'image/png', $2, $4)"#,
        )
        .bind(id)
        .bind(name)
        .bind(vec![1_u8, 2, 3])
        .bind(is_public)
        .execute(&pool)
        .await?;
    }
    let service = service(&pool)?;
    let select = json!({ "_id": true, "name": true });
    for query in [json!({}), json!({ "isPublic": false })] {
        let rows = read(
            &service,
            "File",
            query,
            Some(select.clone()),
            &master_admin(),
        )
        .await?;
        assert_eq!(names(&rows), ["logo.png"]);
    }
    let root = InteractionProps::root();
    let rows = read(&service, "File", json!({}), Some(select), &root).await?;
    assert_eq!(names(&rows), ["export.png", "logo.png"]);
    Ok(())
}

/// Somebody in no project is handed none, not even the one the query
/// names; a master admin, OneUptime itself and the project's people read
/// it.
#[tokio::test]
async fn a_caller_in_no_project_reads_no_project() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let select = json!({ "_id": true, "name": true });
    let mut left_every_project = InteractionProps::for_user(BO, None::<&str>);
    left_every_project.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: Vec::new(),
    });
    for props in [
        InteractionProps::for_user(BO, None::<&str>),
        left_every_project,
    ] {
        for query in [json!({}), json!({ "_id": PROJECT })] {
            let rows = read(&service, "Project", query, Some(select.clone()), &props).await?;
            assert!(rows.is_empty(), "{rows:?}");
        }
    }
    for props in [master_admin(), InteractionProps::root(), owner(ADA)] {
        let query = json!({ "_id": PROJECT });
        let rows = read(&service, "Project", query, Some(select.clone()), &props).await?;
        assert_eq!(names(&rows), ["Acme"]);
    }
    Ok(())
}

/// A person is handed the views shared with the project - those whose
/// facets say so with `true` - and their own, without the columns they did
/// not ask for; a master admin, an API key and OneUptime itself every view.
#[tokio::test]
async fn a_person_reads_the_shared_views_and_their_own() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    insert_views(&pool).await?;
    let service = service(&pool)?;
    let views = |select: Option<Value>, props: InteractionProps| {
        let service = &service;
        async move { read(service, "TableView", json!({}), select, &props).await }
    };
    let has = |rows: &[PgRow], column: &str| rows.iter().all(|row| row.contains_key(column));
    let lacks = |rows: &[PgRow], column: &str| rows.iter().all(|row| !row.contains_key(column));

    let rows = views(Some(json!({ "_id": true, "name": true })), owner(ADA)).await?;
    assert_eq!(names(&rows), ["a mine", "c shared"]);
    assert!(lacks(&rows, "createdByUserId") && lacks(&rows, "facets"));

    let select = json!({ "_id": true, "name": true, "facets": true });
    let rows = views(Some(select), owner(ADA)).await?;
    assert_eq!(names(&rows), ["a mine", "c shared"]);
    assert!(lacks(&rows, "createdByUserId") && has(&rows, "facets"));

    let select = json!({ "_id": true, "name": true, "createdByUserId": true, "facets": false });
    let rows = views(Some(select), owner(ADA)).await?;
    assert_eq!(names(&rows), ["a mine", "c shared"]);
    assert!(has(&rows, "createdByUserId") && lacks(&rows, "facets"));

    // A read that names no columns - what the API hands on for a request that names none -
    // answers each of the same views' `_id` alone, as Node's `findBy` reads one.
    let ids = |rows: &[PgRow]| -> Vec<Option<Value>> {
        rows.iter().map(|row| row.get("_id").cloned()).collect()
    };
    let named = views(Some(json!({ "_id": true, "name": true })), owner(ADA)).await?;
    let rows = views(Some(json!({})), owner(ADA)).await?;
    assert_eq!(ids(&rows), ids(&named));
    assert!(rows
        .iter()
        .all(|row| row.len() == 1 && row.contains_key("_id")));

    let every_view = ["a mine", "b theirs", "c shared", "d said to be shared"];
    let select = json!({ "_id": true, "name": true });
    for props in [master_admin(), api_key(), InteractionProps::root()] {
        let rows = views(Some(select.clone()), props).await?;
        assert_eq!(names(&rows), every_view);
    }

    // Another's views are not counted, and take no place on a page either.
    let table = ou_db_pg::metadata::find_table("TableView").ok_or("no such table")?;
    let count = |props: InteractionProps| {
        let service = &service;
        async move {
            service
                .count_by(table, Map::new(), None, &props, false)
                .await
        }
    };
    assert_eq!(count(owner(ADA)).await?.count, 2);
    assert_eq!(count(master_admin()).await?.count, 4);
    let (sort, select) = (object(json!({ "name": "ASC" })), object(select));
    let ada = owner(ADA);
    let page = service.find_by(
        table,
        Map::new(),
        Some(&select),
        Some(&sort),
        1,
        1,
        &ada,
        false,
    );
    assert_eq!(names(&page.await?.rows), ["c shared"]);
    Ok(())
}

/// A person changes and deletes their own personal views, and no one
/// else's - not even the project's owner; a view shared with the project
/// only whoever may manage those, its maker or not. OneUptime itself and a
/// master admin, any view. (A member whom only `CurrentUser` lets write
/// views writes only those they made: another's is no row of theirs.)
#[tokio::test]
async fn a_person_changes_and_deletes_only_their_own_personal_views() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    insert_views(&pool).await?;
    let service = service(&pool)?;
    let bo = person(BO, &["ProjectMember"]);
    let rename = |name: &str| json!({ "name": name });

    let answer = update(&service, "TableView", MINE, rename("taken"), &bo).await?;
    assert_eq!(answer, Ok(0));
    let answer = delete(&service, "TableView", MINE, &bo).await?;
    assert_eq!(answer, Ok(0));
    let answer = update(&service, "TableView", SHARED, rename("taken"), &bo).await?;
    assert_eq!(answer, refused(VIEW_EDIT_REFUSED_MESSAGE));
    let answer = delete(&service, "TableView", SHARED, &bo).await?;
    assert_eq!(answer, refused(VIEW_DELETE_REFUSED_MESSAGE));
    let answer = update(&service, "TableView", THEIRS, rename("b mine"), &bo).await?;
    assert_eq!(answer, Ok(1));
    let answer = delete(&service, "TableView", SAID_TO_BE_SHARED, &bo).await?;
    assert_eq!(answer, Ok(1));
    assert_eq!(stored_views(&pool).await?, ["a mine", "b mine", "c shared"]);

    // The project's owner manages the shared views, but a person's own are
    // theirs; so is it for the project's API key, which is no person.
    for props in [owner(ADA), api_key()] {
        let answer = update(&service, "TableView", THEIRS, rename("taken"), &props).await?;
        assert_eq!(answer, refused(VIEW_EDIT_REFUSED_MESSAGE));
        let answer = delete(&service, "TableView", THEIRS, &props).await?;
        assert_eq!(answer, refused(VIEW_DELETE_REFUSED_MESSAGE));
    }
    let answer = update(&service, "TableView", MINE, rename("taken"), &api_key()).await?;
    assert_eq!(answer, refused(VIEW_EDIT_REFUSED_MESSAGE));
    let answer = update(&service, "TableView", SHARED, rename("c ours"), &owner(ADA)).await?;
    assert_eq!(answer, Ok(1));
    let answer = update(
        &service,
        "TableView",
        SHARED,
        rename("c shared"),
        &api_key(),
    )
    .await?;
    assert_eq!(answer, Ok(1));
    assert_eq!(stored_views(&pool).await?, ["a mine", "b mine", "c shared"]);

    let answer = update(
        &service,
        "TableView",
        THEIRS,
        rename("b theirs"),
        &master_admin(),
    )
    .await?;
    assert_eq!(answer, Ok(1));
    let root = InteractionProps::root();
    let answer = delete(&service, "TableView", MINE, &root).await?;
    assert_eq!(answer, Ok(1));
    let answer = delete(&service, "TableView", THEIRS, &master_admin()).await?;
    assert_eq!(answer, Ok(1));
    assert_eq!(stored_views(&pool).await?, ["c shared"]);
    Ok(())
}

/// A view is shared with the project - created so, or changed to be - by
/// whoever holds Project Owner, Project Admin or the permission to create,
/// edit or delete views, and by OneUptime itself and master admins; facets
/// that say it with something but `true` share nothing.
#[tokio::test]
async fn only_who_may_manage_shared_views_shares_one() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    insert_views(&pool).await?;
    let service = service(&pool)?;
    let bo = person(BO, &["ProjectMember"]);
    let view = |name: &str, facets: Value| {
        json!({
            "projectId": PROJECT,
            "name": name,
            "tableId": "incidents",
            "query": {},
            "sort": {},
            "itemsOnPage": 10,
            "facets": facets,
        })
    };
    let shared = json!({ "_isSharedWithProject": true });

    let answer = create(&service, "TableView", view("e shared", shared.clone()), &bo).await?;
    assert_eq!(answer, refused(VIEW_SHARE_REFUSED_MESSAGE));
    let said = json!({ "_isSharedWithProject": "true" });
    let answer = create(&service, "TableView", view("e said", said.clone()), &bo).await?;
    assert_eq!(answer, Ok(()));
    let answer = update(
        &service,
        "TableView",
        THEIRS,
        json!({ "facets": shared }),
        &bo,
    )
    .await?;
    assert_eq!(answer, refused(VIEW_SHARE_REFUSED_MESSAGE));
    let answer = update(
        &service,
        "TableView",
        THEIRS,
        json!({ "facets": said }),
        &bo,
    )
    .await?;
    assert_eq!(answer, Ok(1));

    let may_create = person(BO, &["ProjectMember", "CreateTableView"]);
    let answer = create(
        &service,
        "TableView",
        view("f shared", shared.clone()),
        &may_create,
    )
    .await?;
    assert_eq!(answer, Ok(()));
    let may_edit = person(BO, &["ProjectMember", "EditTableView"]);
    let answer = update(
        &service,
        "TableView",
        THEIRS,
        json!({ "facets": shared }),
        &may_edit,
    )
    .await?;
    assert_eq!(answer, Ok(1));
    let answer = update(
        &service,
        "TableView",
        MINE,
        json!({ "name": "taken" }),
        &may_edit,
    )
    .await?;
    assert_eq!(answer, refused(VIEW_EDIT_REFUSED_MESSAGE));
    let may_delete = person(BO, &["ProjectMember", "DeleteTableView"]);
    let answer = delete(&service, "TableView", SHARED, &may_delete).await?;
    assert_eq!(answer, Ok(1));
    let admin = person(ADA, &["ProjectAdmin"]);
    let answer = create(
        &service,
        "TableView",
        view("g shared", shared.clone()),
        &admin,
    )
    .await?;
    assert_eq!(answer, Ok(()));
    // OneUptime itself and a master admin share views as they like.
    for (name, props) in [
        ("h shared", master_admin()),
        ("i shared", InteractionProps::root()),
    ] {
        let answer = create(&service, "TableView", view(name, shared.clone()), &props).await?;
        assert_eq!(answer, Ok(()));
    }

    let shared_views: Vec<String> = sqlx::query_scalar(
        r#"SELECT "name" FROM "TableView"
           WHERE "deletedAt" IS NULL AND "facets" @> '{"_isSharedWithProject": true}'
           ORDER BY "name""#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        shared_views,
        ["b theirs", "f shared", "g shared", "h shared", "i shared"]
    );
    assert_eq!(
        stored_views(&pool).await?,
        [
            "a mine",
            "b theirs",
            "d said to be shared",
            "e said",
            "f shared",
            "g shared",
            "h shared",
            "i shared"
        ]
    );
    Ok(())
}

/// Only OneUptime itself changes or deletes a file: a master admin, who
/// may otherwise do anything, is refused in Node's words.
#[tokio::test]
async fn only_oneuptime_itself_changes_or_deletes_a_file() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let file = "f0000000-0000-4000-8000-000000000001";
    sqlx::query(
        r#"INSERT INTO "File" ("_id", "version", "name", "file", "fileType", "slug", "isPublic")
           VALUES ($1::uuid, 1, 'logo.png', $2, 'image/png', 'logo.png', true)"#,
    )
    .bind(file)
    .bind(vec![1_u8, 2, 3])
    .execute(&pool)
    .await?;
    let service = service(&pool)?;
    let rename = json!({ "name": "brand.png" });

    let answer = update(&service, "File", file, rename.clone(), &master_admin()).await?;
    assert_eq!(answer, refused(FILE_UPDATE_REFUSED_MESSAGE));
    let answer = delete(&service, "File", file, &master_admin()).await?;
    assert_eq!(answer, refused(FILE_DELETE_REFUSED_MESSAGE));

    let root = InteractionProps::root();
    assert_eq!(update(&service, "File", file, rename, &root).await?, Ok(1));
    let name: String = sqlx::query_scalar(r#"SELECT "name" FROM "File" WHERE "_id" = $1::uuid"#)
        .bind(file)
        .fetch_one(&pool)
        .await?;
    assert_eq!(name, "brand.png");
    assert_eq!(delete(&service, "File", file, &root).await?, Ok(1));
    Ok(())
}

/// A monitor OneUptime made for a network device goes with its device, so it keeps checking it,
/// whoever changes it (#17539).
#[tokio::test]
async fn a_monitor_made_for_a_device_keeps_checking_it() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let id = |kind: u8| format!("d0000000-0000-4000-8000-0000000000{kind:02}");
    let (device, other, template, status) = (id(1), id(2), id(3), id(4));
    let kinds = ["Network Device", "Ping", "Website"];
    let mut sql = format!(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
           VALUES ('{device}', 1, '{PROJECT}', 'Core', 'core', '10.0.0.1'),
                  ('{other}', 1, '{PROJECT}', 'Edge', 'edge', '10.0.0.2');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ('{status}', 1, '{PROJECT}', 'Operational', 'operational', '#2ab57d', true, false, 1);
           INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType")
           VALUES ('{template}', 1, '{PROJECT}', 'Devices', 'devices', 'Ping');"#
    );
    for (at, kind) in (10..).zip(kinds) {
        for (monitor, made_for) in [
            (id(at), format!("'{device}'")),
            (id(at + 10), "NULL".into()),
        ] {
            sql += &format!(
                r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "autoProvisionedNetworkDeviceId")
                   VALUES ('{monitor}', 1, '{PROJECT}', '{monitor}', '{monitor}', '{kind}', '{status}', {made_for});"#
            );
        }
    }
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;
    let service = service(&pool)?;

    let steps = |each: &[Value]| {
        let each: Vec<Value> = each
            .iter()
            .map(|step| json!({ "_type": "MonitorStep", "value": step }))
            .collect();
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": each } })
    };
    let polls = |device: &str| json!({ "networkDeviceMonitor": { "networkDeviceId": device } });
    let checks = |kind: &str, value: &str| json!({ "monitorDestination": { "_type": kind, "value": value } });
    let refusals = [
        "An auto-provisioned Network Device monitor cannot be retargeted. Delete it and create a manual monitor for a different device instead.",
        "A Ping, IP, Port or NTP monitor made for a network device must check the device's address in every step.",
        "A Website, API or SSL Certificate monitor made for a network device must check a URL on the device's address in every step.",
    ];
    let elsewhere = [
        steps(&[polls(&device), polls(&other)]),
        steps(&[checks("IP", "10.0.0.1"), json!({})]),
        steps(&[checks("URL", "https:///status")]),
    ];
    let still_there = [
        steps(&[polls(&device), polls("")]),
        steps(&[checks("IP", "10.0.0.7")]),
        steps(&[checks("URL", "https://10.0.0.1:8443/status")]),
    ];
    for (at, refusal) in refusals.into_iter().enumerate() {
        let kind = kinds[at];
        let (made, own) = (id(10 + at as u8), id(20 + at as u8));
        let written = json!({ "monitorSteps": elsewhere[at] });
        let answer = update(&service, "Monitor", &made, written.clone(), &owner(ADA)).await?;
        assert_eq!(answer, Err(DbError::BadData(refusal.to_string())), "{kind}");
        // Somebody's own monitor may check what they like.
        let answer = update(&service, "Monitor", &own, written, &owner(ADA)).await?;
        assert_eq!(answer, Ok(1), "{kind}");
        for data in [
            json!({ "monitorSteps": still_there[at] }),
            json!({ "name": format!("Core ({kind})") }),
        ] {
            let answer = update(&service, "Monitor", &made, data, &owner(ADA)).await?;
            assert_eq!(answer, Ok(1), "{kind}");
        }
    }

    let table = ou_db_pg::metadata::find_table("Monitor").ok_or("no such table")?;
    let root = InteractionProps::root();
    for (template, kind, monitor_steps, refusal) in [
        (
            None,
            "Ping",
            &still_there[1],
            "An auto-provisioned Network Device monitor must be linked to a monitor template.",
        ),
        (Some(&template), "Ping", &elsewhere[1], refusals[1]),
        (
            Some(&template),
            "Manual",
            &still_there[1],
            "Only Network Device, Ping, IP, Port, NTP, Website, API and SSL Certificate monitors can carry auto-provisioning provenance.",
        ),
    ] {
        let monitor = json!({
            "projectId": PROJECT,
            "name": "Core",
            "monitorType": kind,
            "monitorSteps": monitor_steps,
            "currentMonitorStatusId": status,
            "autoProvisionedNetworkDeviceId": other,
            "monitorTemplateId": template,
        });
        let created = service
            .create(table, object(monitor), &root, Vec::new())
            .await;
        assert_eq!(created.map(|_| ()), Err(DbError::BadData(refusal.to_string())));
    }
    Ok(())
}

/// A device has one monitor from each template: another of its monitors is not linked to a template
/// that it has a monitor of, and whoever may read that monitor is told which one it is (#18712).
#[tokio::test]
async fn a_device_has_one_monitor_from_each_template() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let id = |kind: u8| format!("d0000000-0000-4000-8000-0000000000{kind:02}");
    let [device, status, health, cameras, label] = [1, 2, 3, 4, 5].map(id);
    let [old, new, by_hand] = [10, 11, 12].map(id);
    let sql = format!(
        r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname")
           VALUES ('{device}', 1, '{PROJECT}', 'Gate', 'gate', '10.0.0.1');
           INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "isOperationalState", "isOfflineState", "priority")
           VALUES ('{status}', 1, '{PROJECT}', 'Operational', 'operational', '#2ab57d', true, false, 1);
           INSERT INTO "MonitorTemplate" ("_id", "version", "projectId", "templateName", "slug", "monitorType")
           VALUES ('{health}', 1, '{PROJECT}', 'Health', 'health', 'Ping'),
                  ('{cameras}', 1, '{PROJECT}', 'Cameras', 'cameras', 'Ping');
           INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ('{label}', 1, '{PROJECT}', 'Mine', 'mine', '#3b82f6');
           INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "autoProvisionedNetworkDeviceId", "monitorTemplateId")
           VALUES ('{old}', 1, '{PROJECT}', 'Gate Health', 'old', 'Ping', '{status}', '{device}', '{health}'),
                  ('{new}', 1, '{PROJECT}', 'Gate Camera', 'new', 'Ping', '{status}', '{device}', '{cameras}'),
                  ('{by_hand}', 1, '{PROJECT}', 'Gate by Hand', 'by-hand', 'Ping', '{status}', NULL, NULL);
           INSERT INTO "MonitorLabel" ("monitorId", "labelId") VALUES ('{old}', '{label}');"#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(sql))
        .execute(&pool)
        .await?;
    let service = service(&pool)?;
    // Somebody who works with the monitors that have the label.
    let mut somebody = person(ADA, &[]);
    somebody.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: ["ReadProjectMonitor", "EditProjectMonitor"]
                .map(|held| UserPermission::allow(held).with_labels([label.clone()]))
                .to_vec(),
            is_sso_sign_in_awaited: false,
        },
    );

    let named = "The device this monitor was made for already has a monitor linked to this template: Gate Camera. Delete one of the two, or link this one to another template.";
    let unnamed = "The device this monitor was made for already has a monitor linked to this template. Delete one of the two, or link this one to another template.";
    let to_cameras = json!({ "monitorTemplateId": cameras });
    for data in [
        to_cameras.clone(),
        json!({ "monitorTemplate": { "_id": cameras } }),
    ] {
        let answer = update(&service, "Monitor", &old, data, &owner(ADA)).await?;
        assert_eq!(answer, Err(DbError::BadData(named.to_string())));
    }
    let answer = update(&service, "Monitor", &old, to_cameras.clone(), &somebody).await?;
    assert_eq!(answer, Err(DbError::BadData(unnamed.to_string())));
    // When two writes meet, the index says it.
    let unchecked = InteractionProps::root_no_hooks();
    let answer = update(&service, "Monitor", &old, to_cameras.clone(), &unchecked).await?;
    assert_eq!(
        answer.map_err(|refusal| refusal.to_string()),
        Err(unnamed.to_string())
    );

    // The one that is linked to it stays so, and one that was made for no device is not held to it.
    for monitor in [&new, &by_hand] {
        let answer = update(
            &service,
            "Monitor",
            monitor,
            to_cameras.clone(),
            &owner(ADA),
        )
        .await?;
        assert_eq!(answer, Ok(1));
    }
    sqlx::query(r#"UPDATE "Monitor" SET "deletedAt" = NOW() WHERE "_id" = $1::uuid"#)
        .bind(&new)
        .execute(&pool)
        .await?;
    let answer = update(&service, "Monitor", &old, to_cameras, &somebody).await?;
    assert_eq!(answer, Ok(1));
    Ok(())
}

/// A project's admins divide what the server's admin gives it: no signal's share is more than
/// that, as the save leaves it (#17538).
#[tokio::test]
async fn a_signals_share_is_within_what_its_project_is_given() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let service = service(&pool)?;
    let given = json!({ "logsDailyIngestionBudgetInGB": 10, "totalDailyIngestionBudgetInGB": 20 });
    let save = |data: Value, props: InteractionProps| {
        let service = &service;
        async move { update(service, "Project", PROJECT, data, &props).await }
    };
    assert_eq!(save(given, master_admin()).await?, Ok(1));

    let logs = "projectLogsDailyIngestionBudgetInGB";
    let traces = "projectTracesDailyIngestionBudgetInGB";
    let above = |refusal: &str| Err(DbError::BadData(refusal.to_string()));
    assert_eq!(
        save(json!({ logs: 50 }), owner(ADA)).await?,
        above("This project's daily logs budget (50 GB) is more than the project's logs budget (10 GB). A signal share can only subdivide what the instance admin gives the project: set 10 GB or less, or leave it empty.")
    );
    assert_eq!(
        save(json!({ traces: "25" }), owner(ADA)).await?,
        above("This project's daily traces budget (25 GB) is more than the project's total daily budget (20 GB). A signal share can only subdivide what the instance admin gives the project: set 20 GB or less, or leave it empty.")
    );
    assert_eq!(
        save(json!({ logs: 10, traces: 20 }), owner(ADA)).await?,
        Ok(1)
    );

    // Both in one save, by the server's admin.
    let lowered = json!({ logs: 10, "logsDailyIngestionBudgetInGB": 4 });
    assert_eq!(
        save(lowered, master_admin()).await?,
        above("This project's daily logs budget (10 GB) is more than the project's logs budget (4 GB). A signal share can only subdivide what the instance admin gives the project: set 4 GB or less, or leave it empty.")
    );
    let raised = json!({
        logs: 50,
        "logsDailyIngestionBudgetInGB": 60,
        "totalDailyIngestionBudgetInGB": null,
    });
    assert_eq!(save(raised, master_admin()).await?, Ok(1));

    // The budget alone is lowered below a share: the share is held to it, and no later save of
    // something else is refused for it.
    let lowered = json!({ "logsDailyIngestionBudgetInGB": 1 });
    assert_eq!(save(lowered, master_admin()).await?, Ok(1));
    assert_eq!(save(json!({ "name": "Acme EU" }), owner(ADA)).await?, Ok(1));
    Ok(())
}

/// A project's ingestion budget, or whether it publishes its usage as metrics, saved through
/// the API applies at once to the ingest of the server that saved it
/// (`ProjectService.onUpdateSuccess`: `clearProjectCache` and `forgetProject`), not a minute
/// later.
#[tokio::test]
async fn a_projects_budgets_saved_here_apply_at_once_to_this_servers_ingest() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    // This server's ingest: what it reads of the project is kept a minute.
    let gate = PgValkeyBudgetGate::new(pool.clone(), Arc::new(LocalCacheBackend::new(100)));
    let batch = BatchCount {
        bytes: 100,
        charge: None,
    };
    let now = Utc::now();
    let gigabyte = 1024 * 1024 * 1024;
    let send = |bytes: u64| gate.admit_at(PROJECT, "", BudgetSignal::Logs, bytes, now);
    assert!(send(3 * gigabyte)
        .await
        .is_ok_and(|counted| counted.is_none()));
    assert!(gate
        .attribute_at(PROJECT, BudgetSignal::Logs, &batch, Utc::now())
        .await
        .is_none());

    let mut registry = PgHookRegistry::new();
    registry.register("Project", Arc::new(ProjectHooks::default()))?;
    let api = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );
    let root = InteractionProps::root();
    update(
        &api,
        "Project",
        PROJECT,
        json!({ "logsDailyIngestionBudgetInGB": 2 }),
        &root,
    )
    .await??;
    // The batch that reaches the budget is still taken, and the next one refused.
    assert!(send(2 * gigabyte)
        .await
        .is_ok_and(|counted| counted.is_some()));
    assert!(send(1).await.is_err());
    update(
        &api,
        "Project",
        PROJECT,
        json!({ "publishTelemetryUsageMetrics": true }),
        &root,
    )
    .await??;
    assert!(gate
        .attribute_at(PROJECT, BudgetSignal::Logs, &batch, Utc::now())
        .await
        .is_some());
    Ok(())
}

/// On a server that bills its projects a plan is not changed by writing it, and Auto Recharge saved
/// while it is on recharges the project's balances with what is saved (#14264, #17139). A recharge
/// that fails refuses the save, in its words, and nothing is written.
#[tokio::test]
async fn project_hooks_block_direct_plan_edits_and_auto_recharge_low_balances() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let project = Uuid::parse_str(PROJECT)?;
    let (recharges, balance_recharges) = RecordedRecharges::relayed();
    let service = |billing_enabled| -> Result<PgService, HookRegistryError> {
        let hooks = ProjectHooks::with_billing_config(ProjectBillingConfig {
            billing_enabled,
            balance_recharges: balance_recharges.clone(),
            ..ProjectBillingConfig::default()
        });
        let mut registry = PgHookRegistry::new();
        registry.register("Project", Arc::new(hooks))?;
        Ok(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks: registry,
                ..PgServiceConfig::default()
            },
        ))
    };
    let billed = service(true)?;
    let save = async |service: &PgService, columns: Value| {
        update(service, "Project", PROJECT, columns, &owner(ADA)).await
    };
    let refusal = |words: &str| Err(DbError::BadData(words.to_string()));

    let plan = json!({ "paymentProviderPlanId": "price_ent_m" });
    assert_eq!(
        save(&billed, plan).await?,
        refusal(DIRECT_PLAN_UPDATE_REFUSED_MESSAGE)
    );
    let clear_plan = json!({ "paymentProviderPlanId": null });
    assert_eq!(
        save(&billed, clear_plan).await?,
        refusal(DIRECT_PLAN_UPDATE_REFUSED_MESSAGE)
    );

    let both_on = json!({
        "enableAutoRechargeSmsOrCallBalance": true,
        "autoRechargeSmsOrCallByBalanceInUSD": 25,
        "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD": 10,
        "enableAutoRechargeAiBalance": true,
        "autoAiRechargeByBalanceInUSD": 30,
    });
    let by_25_at_10 = AutoRechargeChange {
        recharge_by_in_usd: Some(25),
        when_balance_falls_to_in_usd: Some(10),
    };
    // What the save does not name stays as the project has it.
    let by_30 = AutoRechargeChange {
        recharge_by_in_usd: Some(30),
        when_balance_falls_to_in_usd: None,
    };
    assert_eq!(save(&billed, both_on.clone()).await?, Ok(1));
    assert_eq!(
        recharges.take(),
        [
            Asked::SmsOrCallAsSaved(project, by_25_at_10),
            Asked::AiAsSaved(project, by_30)
        ]
    );

    // Nothing is due for a save that turns it off or leaves it alone, nor without billing. An
    // amount too large to be written is refused before anybody is charged for it.
    for columns in [
        json!({ "enableAutoRechargeSmsOrCallBalance": false }),
        json!({ "autoRechargeSmsOrCallByBalanceInUSD": 50 }),
        json!({ "name": "Acme Inc" }),
    ] {
        assert_eq!(save(&billed, columns).await?, Ok(1));
    }
    assert_eq!(save(&service(false)?, both_on.clone()).await?, Ok(1));
    let too_large = json!({
        "enableAutoRechargeAiBalance": true,
        "autoAiRechargeByBalanceInUSD": 3_000_000_000_i64,
    });
    assert!(save(&billed, too_large).await?.is_err());
    assert_eq!(recharges.take(), []);

    recharges.refuse("Your card was declined.");
    let declined = json!({
        "enableAutoRechargeSmsOrCallBalance": true,
        "autoRechargeSmsOrCallByBalanceInUSD": 75,
    });
    assert_eq!(
        save(&billed, declined).await?,
        refusal("Your card was declined.")
    );
    let by: i32 = sqlx::query_scalar(
        r#"SELECT "autoRechargeSmsOrCallByBalanceInUSD" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(by, 25);
    Ok(())
}

/// Whoever may change the project but not its billing is refused Auto Recharge, for SMS and calls
/// and for AI credits, and the project's card is not charged for the refused save. Whoever manages
/// its billing saves it, and a low balance is recharged at once.
#[tokio::test]
async fn nobody_is_charged_for_an_auto_recharge_that_may_not_be_saved() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let (recharges, balance_recharges) = RecordedRecharges::relayed();
    let mut hooks = PgHookRegistry::new();
    let billed = ProjectHooks::with_billing_config(ProjectBillingConfig {
        billing_enabled: true,
        balance_recharges,
        ..ProjectBillingConfig::default()
    });
    hooks.register("Project", Arc::new(billed))?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool, None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let mut key_of_an_admin = api_key();
    key_of_an_admin.user_tenant_access_permission =
        person(ADA, &["ProjectAdmin"]).user_tenant_access_permission;
    let sms_and_calls = json!({
        "enableAutoRechargeSmsOrCallBalance": true,
        "autoRechargeSmsOrCallByBalanceInUSD": 75,
    });
    let ai_credits = json!({
        "enableAutoRechargeAiBalance": true,
        "autoAiRechargeByBalanceInUSD": 75,
    });

    for columns in [&sms_and_calls, &ai_credits] {
        for caller in [
            person(ADA, &["ProjectAdmin"]),
            person(ADA, &["ReadProject", "EditProject"]),
            person(ADA, &["BillingMember"]),
            person(ADA, &["SecurityAdmin"]),
            key_of_an_admin.clone(),
        ] {
            let saved = update(&service, "Project", PROJECT, columns.clone(), &caller).await?;
            let manages_billing =
                "You need one of these permissions: Project Owner, Manage Billing.";
            assert!(
                matches!(&saved, Err(DbError::BadData(why)) if why.ends_with(manages_billing)),
                "{columns}: {saved:?}"
            );
        }
    }
    assert_eq!(recharges.take(), []);

    let manages_billing = person(ADA, &["ReadProject", "ManageProjectBilling"]);
    let saved = update(
        &service,
        "Project",
        PROJECT,
        sms_and_calls,
        &manages_billing,
    )
    .await?;
    assert_eq!(saved, Ok(1));
    let by_75 = AutoRechargeChange {
        recharge_by_in_usd: Some(75),
        when_balance_falls_to_in_usd: None,
    };
    assert_eq!(
        recharges.take(),
        [Asked::SmsOrCallAsSaved(Uuid::parse_str(PROJECT)?, by_75)]
    );
    Ok(())
}

/// Deleting a `MonitorStatusTimeline` row through `PgService` (BaseAPI CRUD)
/// enforces Node's `MonitorStatusTimelineService` rules (#14073):
/// - deleting a middle row re-chains predecessor's `endsAt` to the next event's `startsAt`;
/// - deleting the newest row reopens its predecessor (`endsAt = NULL`) and updates `Monitor.currentMonitorStatusId`;
/// - deleting the monitor's only row is refused with 400;
/// - deleting the oldest row while it covers part of the last 90 days is refused with 400;
/// - delete-by-query protects each monitor's current row and last 90 days of history.
#[tokio::test]
async fn monitor_status_timeline_delete_hook_rechains_neighbours_and_protects_history() -> TestResult
{
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let status_up = Uuid::new_v4();
    let status_down = Uuid::new_v4();
    let monitor_id = Uuid::new_v4();

    for (sid, name, is_op, prio) in [
        (status_up, "Operational", true, 1),
        (status_down, "Offline", false, 3),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version")
               VALUES ($1, $2::uuid, $3, $4, '#00ff00', $5, $6, 1)"#,
        )
        .bind(sid)
        .bind(PROJECT)
        .bind(name)
        .bind(format!("ms-{sid}"))
        .bind(is_op)
        .bind(prio)
        .execute(&pool)
        .await?;
    }

    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version")
           VALUES ($1, $2::uuid, 'API Monitor', $3, 'API', $4, 1)"#,
    )
    .bind(monitor_id)
    .bind(PROJECT)
    .bind(format!("mon-{monitor_id}"))
    .bind(status_up)
    .execute(&pool)
    .await?;

    let now = chrono::Utc::now();
    let t_old = now - chrono::Duration::days(120);
    let t_1 = now - chrono::Duration::days(10);
    let t_2 = now - chrono::Duration::days(5);
    let t_3 = now - chrono::Duration::days(1);

    let ev_old = Uuid::new_v4();
    let ev_1 = Uuid::new_v4();
    let ev_2 = Uuid::new_v4();
    let ev_3 = Uuid::new_v4();

    for (eid, sid, starts, ends) in [
        (ev_old, status_up, t_old, Some(t_1)),
        (ev_1, status_down, t_1, Some(t_2)),
        (ev_2, status_up, t_2, Some(t_3)),
        (ev_3, status_down, t_3, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatusTimeline"
               ("_id", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt", "version")
               VALUES ($1, $2::uuid, $3, $4, $5, $6, 1)"#,
        )
        .bind(eid)
        .bind(PROJECT)
        .bind(monitor_id)
        .bind(sid)
        .bind(starts)
        .bind(ends)
        .execute(&pool)
        .await?;
    }

    let table = ou_db_pg::metadata::find_table("MonitorStatusTimeline")
        .ok_or("MonitorStatusTimeline table missing")?;

    // 1. Delete middle event `ev_2` -> `ev_1.endsAt` re-chains to `t_3` (ev_3.startsAt).
    let del_mid = svc
        .delete_by(table, ou_db_pg::DeleteBy::by_id(ev_2, owner(ADA)))
        .await?;
    assert_eq!(del_mid, 1);

    let ev1_ends: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "MonitorStatusTimeline" WHERE "_id" = $1"#)
            .bind(ev_1)
            .fetch_one(&pool)
            .await?;
    assert_eq!(
        ev1_ends.map(|dt| dt.timestamp()),
        Some(t_3.timestamp()),
        "predecessor endsAt must re-chain to next event's startsAt"
    );

    // 2. Delete newest event `ev_3` -> `ev_1.endsAt` becomes NULL and Monitor.currentMonitorStatusId becomes status_down!
    let del_newest = svc
        .delete_by(table, ou_db_pg::DeleteBy::by_id(ev_3, owner(ADA)))
        .await?;
    assert_eq!(del_newest, 1);

    let ev1_ends_after: Option<chrono::DateTime<chrono::Utc>> =
        sqlx::query_scalar(r#"SELECT "endsAt" FROM "MonitorStatusTimeline" WHERE "_id" = $1"#)
            .bind(ev_1)
            .fetch_one(&pool)
            .await?;
    assert_eq!(ev1_ends_after, None, "predecessor must reopen as current");

    let cur_status: Uuid =
        sqlx::query_scalar(r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(monitor_id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cur_status, status_down);

    // 3. Oldest event `ev_old` ends at `t_1` (10 days ago -> within 90 days): single-row delete MUST be refused!
    let err_oldest = svc
        .delete_by(table, ou_db_pg::DeleteBy::by_id(ev_old, owner(ADA)))
        .await;
    assert_eq!(
        err_oldest,
        Err(DbError::BadData(
            MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE.to_string()
        ))
    );

    // 4. Delete-by-query across the monitor protects both ev_old (covers last 90 days) and ev_1 (current).
    let mut bulk_q = Map::new();
    bulk_q.insert(
        "monitorId".to_string(),
        Value::String(monitor_id.to_string()),
    );
    let bulk_deleted = svc
        .delete_by(table, ou_db_pg::DeleteBy::new(bulk_q, owner(ADA)))
        .await?;
    assert_eq!(bulk_deleted, 0);

    // 5. Move `ev_old.endsAt` to 100 days ago -> now `ev_old` can be deleted, leaving ONLY `ev_1`,
    //    and attempting to delete the sole remaining event `ev_1` is refused!
    sqlx::query(r#"UPDATE "MonitorStatusTimeline" SET "endsAt" = $2 WHERE "_id" = $1"#)
        .bind(ev_old)
        .bind(now - chrono::Duration::days(100))
        .execute(&pool)
        .await?;
    assert_eq!(
        svc.delete_by(table, ou_db_pg::DeleteBy::by_id(ev_old, owner(ADA)))
            .await?,
        1
    );
    let err_only = svc
        .delete_by(table, ou_db_pg::DeleteBy::by_id(ev_1, owner(ADA)))
        .await;
    assert_eq!(
        err_only,
        Err(DbError::BadData(
            MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string()
        ))
    );
    Ok(())
}

/// A status event is taken out of a history as long as a monitor gets it whose checks go back and
/// forth: without the newest the monitor has the status before it again, without any other the
/// event before runs on up to the next, and no time is left without a status. Of two events that
/// start at the same moment either may go, not both.
#[tokio::test]
async fn a_status_event_leaves_no_hole_in_a_history_of_thousands() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let [up, down, flapping, twice] = [(); 4].map(|()| Uuid::new_v4());
    for (status, name, priority) in [(up, "Operational", 1), (down, "Offline", 2)] {
        sqlx::query(
            r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color",
                 "isOperationalState", "priority", "version")
               VALUES ($1, $2::uuid, $3, $3, '#000000', $4 = 1, $4, 1)"#,
        )
        .bind(status)
        .bind(PROJECT)
        .bind(name)
        .bind(priority)
        .execute(&pool)
        .await?;
    }
    for monitor in [flapping, twice] {
        sqlx::query(
            r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType",
                 "currentMonitorStatusId", "version")
               VALUES ($1, $2::uuid, 'A monitor', $1::text, 'API', $3, 1)"#,
        )
        .bind(monitor)
        .bind(PROJECT)
        .bind(down)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline" ("projectId", "monitorId", "monitorStatusId",
             "startsAt", "endsAt", "version")
           SELECT $1::uuid, $2, CASE i % 2 WHEN 0 THEN $3 ELSE $4 END,
             date_trunc('minute', now()) - i * interval '1 minute',
             CASE WHEN i > 0 THEN date_trunc('minute', now()) - (i - 1) * interval '1 minute' END, 1
           FROM generate_series(0, 10100) i"#,
    )
    .bind(PROJECT)
    .bind(flapping)
    .bind(down)
    .bind(up)
    .execute(&pool)
    .await?;
    let timeline =
        ou_db_pg::metadata::find_table("MonitorStatusTimeline").ok_or("no such table")?;

    for newer in [0_i64, 40, 5_000] {
        let event: Uuid = sqlx::query_scalar(
            r#"SELECT "_id" FROM "MonitorStatusTimeline"
               WHERE "monitorId" = $1 AND "deletedAt" IS NULL
               ORDER BY "startsAt" DESC OFFSET $2 LIMIT 1"#,
        )
        .bind(flapping)
        .bind(newer)
        .fetch_one(&pool)
        .await?;
        let deleted = svc
            .delete_by(timeline, ou_db_pg::DeleteBy::by_id(event, owner(ADA)))
            .await?;
        assert_eq!(deleted, 1);

        let holes: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM (
                 SELECT "endsAt", LEAD("startsAt") OVER (ORDER BY "startsAt") AS "next"
                 FROM "MonitorStatusTimeline" WHERE "monitorId" = $1 AND "deletedAt" IS NULL) e
               WHERE e."endsAt" IS DISTINCT FROM e."next""#,
        )
        .bind(flapping)
        .fetch_one(&pool)
        .await?;
        assert_eq!(holes, 0, "without the event that has {newer} newer ones");
        let status: Uuid = sqlx::query_scalar(
            r#"SELECT "currentMonitorStatusId" FROM "Monitor" WHERE "_id" = $1"#,
        )
        .bind(flapping)
        .fetch_one(&pool)
        .await?;
        assert_eq!(status, up);
    }

    let events: Vec<Uuid> = sqlx::query_scalar(
        r#"INSERT INTO "MonitorStatusTimeline" ("projectId", "monitorId", "monitorStatusId",
             "startsAt", "version")
           SELECT $1::uuid, $2, s, now(), 1 FROM UNNEST($3::uuid[]) s RETURNING "_id""#,
    )
    .bind(PROJECT)
    .bind(twice)
    .bind(vec![up, down])
    .fetch_all(&pool)
    .await?;
    let first = events.iter().min().ok_or("two events")?;
    let last = events.iter().max().ok_or("two events")?;
    let delete =
        |event: Uuid| svc.delete_by(timeline, ou_db_pg::DeleteBy::by_id(event, owner(ADA)));
    assert_eq!(delete(*first).await, Ok(1));
    assert_eq!(
        delete(*last).await,
        Err(DbError::BadData(
            MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE.to_string()
        ))
    );
    Ok(())
}

#[tokio::test]
async fn team_member_hooks_seed_default_notification_settings_and_enforce_seat_limits() -> TestResult
{
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let project_id = Uuid::new_v4();
    let team_a = Uuid::new_v4();
    let team_b = Uuid::new_v4();
    let user_1 = Uuid::new_v4();
    let user_2 = Uuid::new_v4();

    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug", "isEmailVerified")
           VALUES ($1, 1, 'tm1@example.com', 'User One', 'tm1-user', TRUE),
                  ($2, 1, 'tm2@example.com', 'User Two', 'tm2-user', TRUE)"#,
    )
    .bind(user_1)
    .bind(user_2)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "planName")
           VALUES ($1, 1, 'Free Proj', 'free-proj', 'Free')"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;

    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $3, 'Team A', 'team-a'), ($2, 1, $3, 'Team B', 'team-b')"#,
    )
    .bind(team_a)
    .bind(team_b)
    .bind(project_id)
    .execute(&pool)
    .await?;

    for table in ["IncidentSeverity", "AlertSeverity"] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "color", "order")
               VALUES (1, $1, 'Critical', 'critical', '#dc2626', 1), (1, $1, 'Minor', 'minor', '#dc2626', 2)"#
        )))
        .bind(project_id)
        .execute(&pool)
        .await?;
    }

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let mut cfg = PgServiceConfig {
        hooks,
        ..Default::default()
    };
    cfg.rbac.is_billing_enabled = true;
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let tm_table = ou_db_pg::metadata::find_table("TeamMember").ok_or("TeamMember table")?;

    // 1. First member created accepted -> allowed on Free plan AND seeds all 56 default notification settings!
    let mut first = Map::new();
    first.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    first.insert("teamId".to_string(), Value::String(team_a.to_string()));
    first.insert("userId".to_string(), Value::String(user_1.to_string()));
    first.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    svc.create(tm_table, first, &InteractionProps::root(), Vec::new())
        .await?;

    let seeded_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(seeded_count, 56);
    // Two severities of each kind, for incidents and alerts and for their episodes.
    assert_eq!(address_rules(&pool, project_id, user_1).await?, (8, 2));

    // 2. Adding user_1 to a second team on the Free plan succeeds (already counted!) and stays idempotent at 56.
    let mut second_team = Map::new();
    second_team.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    second_team.insert("teamId".to_string(), Value::String(team_b.to_string()));
    second_team.insert("userId".to_string(), Value::String(user_1.to_string()));
    second_team.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    svc.create(tm_table, second_team, &InteractionProps::root(), Vec::new())
        .await?;

    let seeded_after: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_1)
    .fetch_one(&pool)
    .await?;
    assert_eq!(seeded_after, 56);
    assert_eq!(address_rules(&pool, project_id, user_1).await?, (8, 2));

    // 3. Adding a second distinct user on the Free plan is refused with exact Node message!
    let mut second_user = Map::new();
    second_user.insert(
        "projectId".to_string(),
        Value::String(project_id.to_string()),
    );
    second_user.insert("teamId".to_string(), Value::String(team_a.to_string()));
    second_user.insert("userId".to_string(), Value::String(user_2.to_string()));
    second_user.insert("hasAcceptedInvitation".to_string(), Value::Bool(false));
    let free_err = svc
        .create(
            tm_table,
            second_user.clone(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        free_err.err(),
        Some(DbError::BadData(
            ou_domain_core::hooks::TEAM_MEMBER_LIMIT_REACHED_FOR_FREE_PLAN_MESSAGE.to_string()
        ))
    );

    // 4. Switching to Growth with seatLimit = 1 refuses with seat-limit message; raising seatLimit = 2 allows pending invite,
    //    and accepting the pending invite seeds all 56 default settings for user_2!
    sqlx::query(r#"UPDATE "Project" SET "planName" = 'Growth', "seatLimit" = 1 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let seat_err = svc
        .create(
            tm_table,
            second_user.clone(),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        seat_err.err(),
        Some(DbError::BadData(
            ou_domain_core::hooks::TEAM_MEMBER_LIMIT_REACHED_MESSAGE.to_string()
        ))
    );

    sqlx::query(r#"UPDATE "Project" SET "seatLimit" = 2 WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let pending_row = svc
        .create(tm_table, second_user, &InteractionProps::root(), Vec::new())
        .await?;
    let pending_id = pending_row
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("pending TeamMember _id")?
        .to_string();

    let before_accept: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(before_accept, 0);
    assert_eq!(address_rules(&pool, project_id, user_2).await?, (0, 0));

    let mut accept_q = Map::new();
    accept_q.insert("_id".to_string(), Value::String(pending_id));
    let mut accept_d = Map::new();
    accept_d.insert("hasAcceptedInvitation".to_string(), Value::Bool(true));
    svc.update_by(
        tm_table,
        ou_db_pg::UpdateBy::new(accept_q, accept_d, InteractionProps::root()),
    )
    .await?;

    let after_accept: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "UserNotificationSetting" WHERE "projectId" = $1 AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(user_2)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_accept, 56);
    assert_eq!(address_rules(&pool, project_id, user_2).await?, (8, 2));
    Ok(())
}

/// How many rules at once the person's address has: those of a severity, and the shift rules
/// without one.
async fn address_rules(
    pool: &sqlx::PgPool,
    project: Uuid,
    person: Uuid,
) -> Result<(i64, i64), sqlx::Error> {
    sqlx::query_as(
        r#"SELECT COUNT(*) FILTER (WHERE COALESCE("incidentSeverityId", "alertSeverityId") IS NOT NULL),
                  COUNT(*) FILTER (WHERE COALESCE("incidentSeverityId", "alertSeverityId") IS NULL
                                     AND "ruleType" IN ('When user goes on call', 'When user goes off call'))
           FROM "UserNotificationRule"
           WHERE "projectId" = $1 AND "userId" = $2 AND "userEmailId" IS NOT NULL
             AND "notifyAfterMinutes" = 0 AND "deletedAt" IS NULL"#,
    )
    .bind(project)
    .bind(person)
    .fetch_one(pool)
    .await
}

#[tokio::test]
async fn project_create_seeds_defaults_and_team_member_resolves_email() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let creator_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "User" ("_id", "version", "email", "slug", "isEmailVerified", "isMasterAdmin")
           VALUES ($1, 1, 'creator@example.com', 'creator-test', true, false)"#,
    )
    .bind(creator_id)
    .execute(&pool)
    .await?;

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let cfg = PgServiceConfig {
        hooks,
        ..Default::default()
    };
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);

    // 1. Creating a project with createdByUserId seeds default lookup rows + Owners/Admin/Members teams + creator TeamMember.
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;
    let mut proj_data = Map::new();
    proj_data.insert("name".to_string(), Value::String("Seeded Co".to_string()));
    proj_data.insert(
        "createdByUserId".to_string(),
        Value::String(creator_id.to_string()),
    );
    let created_project = svc
        .create(
            project_table,
            proj_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    let project_id = Uuid::parse_str(
        created_project
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("project _id")?,
    )?;

    for (table, sql, expected_min) in [
        (
            "MonitorStatus",
            r#"SELECT COUNT(*) FROM "MonitorStatus" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3_i64,
        ),
        (
            "IncidentState",
            r#"SELECT COUNT(*) FROM "IncidentState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3,
        ),
        (
            "IncidentSeverity",
            r#"SELECT COUNT(*) FROM "IncidentSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3,
        ),
        (
            "AlertState",
            r#"SELECT COUNT(*) FROM "AlertState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3,
        ),
        (
            "AlertSeverity",
            r#"SELECT COUNT(*) FROM "AlertSeverity" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            2,
        ),
        (
            "ScheduledMaintenanceState",
            r#"SELECT COUNT(*) FROM "ScheduledMaintenanceState" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            4,
        ),
        (
            "IncidentPostmortemStatus",
            r#"SELECT COUNT(*) FROM "IncidentPostmortemStatus" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            4,
        ),
        (
            "IncidentRole",
            r#"SELECT COUNT(*) FROM "IncidentRole" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            1,
        ),
        (
            "SecurityCasePriority",
            r#"SELECT COUNT(*) FROM "SecurityCasePriority" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            5,
        ),
        (
            "SecurityCaseStatus",
            r#"SELECT COUNT(*) FROM "SecurityCaseStatus" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            4,
        ),
        (
            "Team",
            r#"SELECT COUNT(*) FROM "Team" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3,
        ),
        (
            "TeamPermission",
            r#"SELECT COUNT(*) FROM "TeamPermission" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
            3,
        ),
    ] {
        let count: i64 = sqlx::query_scalar(sql)
            .bind(project_id)
            .fetch_one(&pool)
            .await?;
        assert!(
            count >= expected_min,
            "expected at least {expected_min} seeded rows in {table}, got {count}"
        );
    }

    let creator_memberships: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember"
           WHERE "projectId" = $1 AND "userId" = $2 AND "hasAcceptedInvitation" = true AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .bind(creator_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(creator_memberships, 1);
    // Whoever made the project is paged by email in every severity it began with.
    let severities: i64 = sqlx::query_scalar(
        r#"SELECT (SELECT COUNT(*) FROM "IncidentSeverity" WHERE "projectId" = $1)
                + (SELECT COUNT(*) FROM "AlertSeverity" WHERE "projectId" = $1)"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        address_rules(&pool, project_id, creator_id).await?,
        (severities * 2, 2)
    );

    // 2. TeamMember creation with miscDataProps.email resolves existing user (auto-accepting
    //    because creator is already in the project) AND creates a placeholder User for a newcomer!
    let members_team_id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "Team" WHERE "projectId" = $1 AND "name" = 'Members' AND "deletedAt" IS NULL"#,
    )
    .bind(project_id)
    .fetch_one(&pool)
    .await?;

    let tm_table = ou_db_pg::metadata::find_table("TeamMember").ok_or("TeamMember table")?;
    let mut existing_invite = ou_db_pg::CreateBy::new(
        serde_json::json!({
            "projectId": project_id.to_string(),
            "teamId": members_team_id.to_string(),
        })
        .as_object()
        .cloned()
        .ok_or("obj")?,
        InteractionProps::root(),
    );
    existing_invite.misc_data_props.insert(
        "email".to_string(),
        Value::String("CREATOR@example.com".to_string()),
    );
    let added_existing = svc.create_with(tm_table, existing_invite).await?.record;
    assert_eq!(
        added_existing.get("userId").and_then(Value::as_str),
        Some(creator_id.to_string().as_str())
    );
    assert_eq!(
        added_existing.get("hasAcceptedInvitation"),
        Some(&Value::Bool(true))
    );

    let mut newcomer_invite = ou_db_pg::CreateBy::new(
        serde_json::json!({
            "projectId": project_id.to_string(),
            "teamId": members_team_id.to_string(),
        })
        .as_object()
        .cloned()
        .ok_or("obj")?,
        InteractionProps::root(),
    );
    newcomer_invite.misc_data_props.insert(
        "email".to_string(),
        Value::String("newcomer@example.com".to_string()),
    );
    let added_newcomer = svc.create_with(tm_table, newcomer_invite).await?.record;
    let newcomer_uid = added_newcomer
        .get("userId")
        .and_then(Value::as_str)
        .ok_or("newcomer userId")?;
    assert!(Uuid::parse_str(newcomer_uid).is_ok());
    assert_ne!(newcomer_uid, creator_id.to_string());

    Ok(())
}

#[derive(Default)]
struct RecordingAccessAnnouncer {
    changes: Mutex<Vec<AccessChange>>,
}

#[async_trait::async_trait]
impl AccessChangeAnnouncer for RecordingAccessAnnouncer {
    async fn announce(&self, change: AccessChange) {
        self.changes.lock().push(change);
    }
}

/// Turning on `requireSsoForLogin` (or pinning a provider) is refused
/// when no enabled SSO provider can sign people in to the project, accepted once
/// an enabled provider reaches the project (project-level or global), and announces
/// `SignInRulesChanged` / `ProjectBlockChanged` so `PgAuthResolver` immediately
/// drops stale cached project standing.
#[tokio::test]
async fn project_hooks_enforce_sso_lockout_guard_and_announce_access_changes() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let recorded = Arc::new(RecordingAccessAnnouncer::default());
    let access_relay = AccessChangeRelay::new();
    access_relay.relay_to(Arc::clone(&recorded) as Arc<dyn AccessChangeAnnouncer>);

    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_relays(&mut hooks, PermissionRefreshRelay::new(), access_relay)?;
    register_sso_model_hooks(&mut hooks)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..Default::default()
        },
    );

    // 1. Creating a project with requireSsoForLogin = true without an enabled global provider fails.
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;
    let mut create_props = InteractionProps::for_user(ADA, None::<&str>);
    create_props.is_multi_tenant_request = true;
    create_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    // However the switch is sent, as it is stored as true.
    let on = [
        json!(true),
        json!("true"),
        json!("1"),
        json!("yes"),
        json!(1),
    ];
    for switch in &on {
        let create_err = svc
            .create(
                project_table,
                json!({ "name": "Locked Out", "requireSsoForLogin": switch })
                    .as_object()
                    .cloned()
                    .ok_or("obj")?,
                &create_props,
                Vec::new(),
            )
            .await;
        assert_eq!(
            create_err.err(),
            Some(DbError::BadData(
                NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string()
            )),
            "{switch}"
        );
    }

    // 2. Updating Project.requireSsoForLogin = true without any provider is refused.
    for switch in &on {
        let no_provider = update(
            &svc,
            "Project",
            PROJECT,
            json!({ "requireSsoForLogin": switch }),
            &owner(ADA),
        )
        .await?;
        assert_eq!(
            no_provider,
            Err(DbError::BadData(
                NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string()
            )),
            "{switch}"
        );
    }

    // 3. A disabled ProjectSSO still refuses requiring SSO and refuses pinning it.
    let sso_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "ProjectSSO"
           ("_id", "projectId", "name", "description", "signatureMethod", "digestMethod",
            "signOnURL", "issuerURL", "publicCertificate", "isEnabled", "version")
           VALUES ($1, $2::uuid, 'SAML', 'desc', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/saml', 'https://idp.example.com', 'cert', false, 1)"#,
    )
    .bind(sso_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let disabled_err = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "requireSsoForLogin": true }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(
        disabled_err,
        Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string()
        ))
    );

    let pinned_disabled = update(
        &svc,
        "Project",
        PROJECT,
        json!({
            "requireSsoForLogin": true,
            "requireSsoWithSsoProviderId": sso_id.to_string(),
        }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(
        pinned_disabled,
        Err(DbError::BadData(
            REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE.to_string()
        ))
    );

    // 4. Enabling ProjectSSO lets the update succeed AND announces SignInRulesChanged!
    sqlx::query(r#"UPDATE "ProjectSSO" SET "isEnabled" = true WHERE "_id" = $1"#)
        .bind(sso_id)
        .execute(&pool)
        .await?;

    let enabled_ok = update(
        &svc,
        "Project",
        PROJECT,
        json!({
            "requireSsoForLogin": true,
            "requireSsoWithSsoProviderId": sso_id.to_string(),
        }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(enabled_ok, Ok(1));
    assert_eq!(
        recorded.changes.lock().clone(),
        vec![AccessChange::SignInRulesChanged {
            project_id: Some(PROJECT.to_string()),
        }]
    );

    // 5. Turning requireSsoForLogin off works even after disabling ProjectSSO, and announces again.
    sqlx::query(r#"UPDATE "ProjectSSO" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(sso_id)
        .execute(&pool)
        .await?;
    recorded.changes.lock().clear();
    let turned_off = update(
        &svc,
        "Project",
        PROJECT,
        json!({
            "requireSsoForLogin": false,
            "requireSsoWithSsoProviderId": Value::Null,
        }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(turned_off, Ok(1));
    assert_eq!(
        recorded.changes.lock().clone(),
        vec![AccessChange::SignInRulesChanged {
            project_id: Some(PROJECT.to_string()),
        }]
    );

    // 6. A restricted GlobalSSO attached to another project does not reach this project
    // until an enabled GlobalSSOProject attaches it too.
    let global_sso_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "GlobalSSO"
           ("_id", "name", "description", "signatureMethod", "digestMethod",
            "signOnURL", "issuerURL", "publicCertificate", "isEnabled",
            "restrictToAttachedProjects", "version")
           VALUES ($1, 'Global SAML', 'desc', 'RSA-SHA256', 'SHA256',
                   'https://idp.example.com/global', 'https://idp.example.com', 'cert', true, true, 1)"#,
    )
    .bind(global_sso_id)
    .execute(&pool)
    .await?;
    let other_project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'Other', $2)"#,
    )
    .bind(other_project_id)
    .bind(format!("other-{}", other_project_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "GlobalSSOProject" ("_id", "globalSsoId", "projectId", "isEnabled", "version")
           VALUES ($1, $2, $3, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(global_sso_id)
    .bind(other_project_id)
    .execute(&pool)
    .await?;

    let restricted_unattached = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "requireSsoForLogin": true }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(
        restricted_unattached,
        Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string()
        ))
    );

    sqlx::query(
        r#"INSERT INTO "GlobalSSOProject" ("_id", "globalSsoId", "projectId", "isEnabled", "version")
           VALUES ($1, $2, $3::uuid, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(global_sso_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let attached_ok = update(
        &svc,
        "Project",
        PROJECT,
        json!({
            "requireSsoForLogin": true,
            "requireSsoWithSsoProviderId": global_sso_id.to_string(),
        }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(attached_ok, Ok(1));

    // 7. Blocking a project announces ProjectBlockChanged.
    recorded.changes.lock().clear();
    let blocked = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "isBlocked": true }),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(blocked, Ok(1));
    assert_eq!(
        recorded.changes.lock().clone(),
        vec![AccessChange::ProjectBlockChanged {
            project_id: PROJECT.to_string(),
        }]
    );

    Ok(())
}

/// Creating a `Project` initializes `welcomeChecklistState` to `{ "startedWithOutcomes": true }`
/// and strips caller-provided `goals` for non-root callers (`ProjectService.ts:1443-1446`).
#[tokio::test]
async fn project_hooks_initialize_welcome_checklist_state_and_strip_goals() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;

    // Regular user creating a project: forged welcomeChecklistState is overwritten.
    let mut create_props = InteractionProps::for_user(ADA, None::<&str>);
    create_props.is_multi_tenant_request = true;
    create_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    let created = svc
        .create(
            project_table,
            object(json!({
                "name": "Fresh Project",
                "welcomeChecklistState": { "finishedAt": "2026-01-01T00:00:00.000Z" }
            })),
            &create_props,
            Vec::new(),
        )
        .await?;
    let project_id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("created project id")?;

    let (stored_goals, stored_state): (Option<Value>, Option<Value>) = sqlx::query_as(
        r#"SELECT "goals", "welcomeChecklistState" FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(stored_goals, None);
    assert_eq!(stored_state, Some(json!({ "startedWithOutcomes": true })));

    // Master admin creating a project: caller-supplied goals are stripped too.
    let mut master_props = master_admin();
    master_props.tenant_id = None;
    master_props.is_multi_tenant_request = true;
    let master_created = svc
        .create(
            project_table,
            object(json!({
                "name": "Master Project",
                "goals": ["uptime"],
                "welcomeChecklistState": { "finishedAt": "2026-01-01T00:00:00.000Z" }
            })),
            &master_props,
            Vec::new(),
        )
        .await?;
    let master_project_id = master_created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("master project id")?;
    let (master_goals, master_state): (Option<Value>, Option<Value>) = sqlx::query_as(
        r#"SELECT "goals", "welcomeChecklistState" FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&master_project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(master_goals, None);
    assert_eq!(master_state, Some(json!({ "startedWithOutcomes": true })));

    Ok(())
}

/// `MonitorTemplateHooks` rejects unsupported `doNotSyncFields` values on create and update
/// (`MonitorTemplateService.validateSyncFields`).
#[tokio::test]
async fn monitor_template_hooks_reject_unsupported_do_not_sync_fields() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let template_table =
        ou_db_pg::metadata::find_table("MonitorTemplate").ok_or("MonitorTemplate table")?;

    let valid_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "doNotSyncFields": ["monitorDestination", "requestHeaders"],
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }
                }
            }]
        }
    });
    let invalid_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "doNotSyncFields": ["monitorCriteria"]
                }
            }]
        }
    });

    let bad_create = create(
        &svc,
        "MonitorTemplate",
        json!({
            "projectId": PROJECT,
            "templateName": "Bad API Template",
            "monitorType": "API",
            "monitorSteps": invalid_steps
        }),
        &owner(ADA),
    )
    .await?;
    assert!(
        matches!(bad_create, Err(DbError::BadData(m)) if m.contains("Unsupported do not sync field"))
    );

    let created = svc
        .create(
            template_table,
            object(json!({
                "projectId": PROJECT,
                "templateName": "Good API Template",
                "monitorType": "API",
                "monitorSteps": valid_steps
            })),
            &owner(ADA),
            Vec::new(),
        )
        .await?;
    let template_id = created
        .record
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("created template id")?;

    let wrong_type_steps = json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [{
                "_type": "MonitorStep",
                "value": {
                    "id": "step-1",
                    "doNotSyncFields": ["databaseMonitor.connection"],
                    "monitorCriteria": {
                        "_type": "MonitorCriteria",
                        "value": { "monitorCriteriaInstanceArray": [] }
                    }
                }
            }]
        }
    });
    let bad_update = update(
        &svc,
        "MonitorTemplate",
        &template_id,
        json!({ "monitorSteps": wrong_type_steps }),
        &owner(ADA),
    )
    .await?;
    assert!(
        matches!(bad_update, Err(DbError::BadData(m)) if m.contains("Unsupported do not sync field"))
    );

    Ok(())
}

/// A template's steps are completed as a monitor's are: every monitor made or synced from it
/// takes them, ids and all (#17369).
#[tokio::test]
async fn a_monitor_templates_steps_are_completed_as_a_monitors_are() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let status = json!({
        "projectId": PROJECT, "name": "Operational", "slug": "operational", "color": "#2ab57d",
        "priority": 1, "isOperationalState": true,
    });
    let root = InteractionProps::root_no_hooks();
    create(&svc, "MonitorStatus", status, &root).await??;
    let status_id: Uuid = sqlx::query_scalar(r#"SELECT "_id" FROM "MonitorStatus""#)
        .fetch_one(&pool)
        .await?;

    let steps = |day: &str| {
        let at = |time: &str| json!({"_type": "DateTime", "value": time});
        let hours = json!({"_type": "RestrictionTimes", "value": {
            "restrictionType": "Weekly", "dayRestrictionTimes": null,
            "weeklyRestrictionTimes": [{
                "startDay": day, "endDay": day,
                "startTime": at("2026-01-07T07:00:00.000Z"),
                "endTime": at("2026-01-07T17:00:00.000Z"),
            }],
        }});
        json!({"_type": "MonitorSteps", "value": {"monitorStepsInstanceArray": [{
            "_type": "MonitorStep", "value": {
                "metricMonitor": {
                    "rollingTime": "Past 5 Minutes",
                    "metricViewConfig": {"formulaConfigs": [], "queryConfigs": [{
                        "metricQueryData": {"filterData": {
                            "metricName": "azure_incomingmessages_total",
                            "attributes": {"azuremonitor.resource_id":
                                "/subscriptions/s1/resourceGroups/shop/providers/Microsoft.EventHub/namespaces/orders"},
                        }},
                    }]},
                },
                "monitorCriteria": {"_type": "MonitorCriteria", "value": {
                    "monitorCriteriaInstanceArray": [{
                        "_type": "MonitorCriteriaInstance", "value": {
                            "name": "No orders", "filterCondition": "All",
                            "filters": [{"checkOn": "Metric Value", "filterType": "Less Than", "value": 1}],
                            "incidents": [], "alerts": [],
                            "activeHours": hours, "activeHoursTimezone": "Europe/Oslo",
                        },
                    }],
                }},
            },
        }]}})
    };
    let template = |day: &str| {
        json!({
            "projectId": PROJECT, "templateName": "Orders", "monitorType": "Metrics",
            "monitorSteps": steps(day),
        })
    };
    let is_refused = |written: Result<u64, DbError>| {
        matches!(written, Err(DbError::BadData(why)) if why.starts_with(
            "The active hours of criteria \"No orders\" were not saved. activeHours.value.weeklyRestrictionTimes[0].startTime is 2026-01-07T07:00:00.000Z, a Wednesday in Europe/Oslo"
        ))
    };
    let owner = owner(ADA);
    let made = create(&svc, "MonitorTemplate", template("Monday"), &owner).await?;
    assert!(is_refused(made.map(|()| 0)));
    create(&svc, "MonitorTemplate", template("Wednesday"), &owner).await??;
    let stored = async || {
        sqlx::query_as::<_, (Uuid, Value)>(r#"SELECT "_id", "monitorSteps" FROM "MonitorTemplate""#)
            .fetch_one(&pool)
            .await
    };
    let (id, made) = stored().await?;
    let id = id.to_string();
    let step = &made["value"]["monitorStepsInstanceArray"][0]["value"];
    let criteria = &step["monitorCriteria"]["value"]["monitorCriteriaInstanceArray"][0]["value"];
    for id in [&step["id"], &criteria["id"]] {
        assert!(
            id.as_str().is_some_and(|id| Uuid::parse_str(id).is_ok()),
            "{made}"
        );
    }
    assert_eq!(made["value"]["defaultMonitorStatusId"], json!(status_id));
    let query = &step["metricMonitor"]["metricViewConfig"]["queryConfigs"][0]["metricQueryData"];
    assert_eq!(query["filterData"]["aggegationType"], json!("Sum"));

    // Sent again as they were written, they keep their ids.
    let again = json!({"monitorSteps": steps("Wednesday")});
    update(&svc, "MonitorTemplate", &id, again, &owner).await??;
    assert_eq!(stored().await?.1, made);
    let wrong = json!({"monitorSteps": steps("Monday")});
    let written = update(&svc, "MonitorTemplate", &id, wrong.clone(), &owner).await?;
    assert!(is_refused(written));
    // One it holds since before is not judged again.
    update(&svc, "MonitorTemplate", &id, wrong.clone(), &root).await??;
    update(&svc, "MonitorTemplate", &id, wrong, &owner).await??;
    Ok(())
}

/// A template's steps are judged as a monitor's are, since every monitor made or synced from it
/// takes them (#17033, `MonitorTemplateService.onBeforeCreate`, `onBeforeUpdate`).
#[tokio::test]
async fn a_template_keeps_only_steps_a_check_can_judge() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let mut policies = Vec::new();
    for _ in 0..2 {
        let id: Uuid = sqlx::query_scalar(
            r#"INSERT INTO "OnCallDutyPolicy" ("version", "projectId", "name", "slug")
               VALUES (1, $1::uuid, 'Nights', gen_random_uuid()) RETURNING "_id""#,
        )
        .bind(PROJECT)
        .fetch_one(&pool)
        .await?;
        policies.push(id.to_string());
    }
    let paging = |filter_type: &str, policy: &str| {
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "monitorCriteria": { "_type": "MonitorCriteria", "value": {
                "monitorCriteriaInstanceArray": [{ "_type": "MonitorCriteriaInstance", "value": {
                    "name": "Down",
                    "filterCondition": "Any",
                    "filters": [{ "checkOn": "Response Status Code", "filterType": filter_type, "value": 500 }],
                    "createIncidents": true,
                    "incidents": [{ "title": "Down", "onCallPolicyIds": [policy] }],
                } }],
            } } },
        }] } })
    };
    let template = |steps: Value| {
        json!({
            "projectId": PROJECT, "templateName": "Shop", "monitorType": "API", "monitorSteps": steps,
        })
    };
    let ada = owner(ADA);

    create(
        &svc,
        "MonitorTemplate",
        template(paging(">=", &policies[0])),
        &ada,
    )
    .await??;
    let stored = || {
        sqlx::query_as::<_, (String, Value)>(
            r#"SELECT "_id"::text, "monitorSteps" FROM "MonitorTemplate""#,
        )
        .fetch_one(&pool)
    };
    let (id, steps) = stored().await?;
    let filter = "/value/monitorStepsInstanceArray/0/value/monitorCriteria/value/monitorCriteriaInstanceArray/0/value/filters/0/filterType";
    assert_eq!(
        steps.pointer(filter),
        Some(&json!("Greater Than Or Equal To"))
    );

    sqlx::query(r#"DELETE FROM "OnCallDutyPolicy""#)
        .execute(&pool)
        .await?;
    for (steps, refusal) in [
        (paging("Is Equal", &policies[0]), "Criteria \"Down\": filters[0].filterType \"Is Equal\" is not a value OneUptime reads there. ".to_string()),
        (paging("Equal To", &policies[1]), format!("This monitor's criteria references records that are not in this project: On-Call Policy (criteria \"Down\" incident on-call policy) \"{}\". ", policies[1])),
    ] {
        for answer in [
            create(&svc, "MonitorTemplate", template(steps.clone()), &ada).await?,
            update(&svc, "MonitorTemplate", &id, json!({ "monitorSteps": steps }), &ada)
                .await?
                .map(|_| ()),
        ] {
            assert!(
                matches!(&answer, Err(DbError::BadData(told)) if told.starts_with(&refusal)),
                "{answer:?}"
            );
        }
    }
    assert_eq!(
        stored().await?,
        (id.clone(), steps),
        "a refused write changes nothing"
    );

    // The policy it pages is gone, which stops no change of anything else.
    for data in [
        json!({ "templateName": "Storefront" }),
        json!({ "monitorSteps": paging("Equal To", &policies[0]) }),
    ] {
        assert_eq!(update(&svc, "MonitorTemplate", &id, data, &ada).await??, 1);
    }
    assert_eq!(stored().await?.1.pointer(filter), Some(&json!("Equal To")));
    Ok(())
}

/// Where a template's step goes is read as a monitor's is, whoever writes it (#18166).
#[tokio::test]
async fn a_template_of_an_address_that_is_none_is_refused() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let steps = |kind: &str, address: &str, port: Value| {
        json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "monitorDestination": { "_type": kind, "value": address },
                "monitorDestinationPort": port,
                "monitorCriteria": {
                    "_type": "MonitorCriteria", "value": { "monitorCriteriaInstanceArray": [] },
                },
            },
        }] } })
    };
    let template = |steps: Value| {
        json!({
            "projectId": PROJECT, "templateName": "Shop", "monitorType": "Port", "monitorSteps": steps,
        })
    };
    let ada = owner(ADA);
    let right = template(steps("Hostname", "db.example.com", json!(5432)));
    create(&svc, "MonitorTemplate", right, &ada).await??;
    let (id, saved): (String, Value) =
        sqlx::query_as(r#"SELECT "_id"::text, "monitorSteps" FROM "MonitorTemplate""#)
            .fetch_one(&pool)
            .await?;
    let port = "/value/monitorStepsInstanceArray/0/value/monitorDestinationPort";
    let read = json!({ "_type": "Port", "value": 5432 });
    assert_eq!(saved.pointer(port), Some(&read));

    for (wrong, refusal) in [
        (
            steps("Hostname", "my server", json!(5432)),
            "Hostname my server is not in valid format.",
        ),
        (
            steps("IP", "10.0.0.300", json!(5432)),
            "IP is not a valid address",
        ),
        (
            steps("IP", "10.0.0.7", json!(70000)),
            "Port is not in valid format.",
        ),
    ] {
        for caller in [&ada, &InteractionProps::root()] {
            let refused = DbError::BadData(refusal.to_string());
            let made = template(wrong.clone());
            let made = create(&svc, "MonitorTemplate", made, caller).await?;
            assert_eq!(made, Err(refused.clone()));
            let changed = json!({ "monitorSteps": wrong });
            let changed = update(&svc, "MonitorTemplate", &id, changed, caller).await?;
            assert_eq!(changed, Err(refused));
        }
    }
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct RecordedSubscribe {
    project_id: String,
    customer_id: String,
    plan_name: String,
    is_yearly: bool,
    quantity: u64,
    trial_is_plans_trial: bool,
    promo_code: Option<String>,
    metered_plan_count: usize,
    priced_metered_plan_count: usize,
}

#[derive(Debug)]
struct RecordingLifecycleBilling {
    refuses_to_subscribe: bool,
    valid_promo_codes: Vec<String>,
    trial_ends_at: Option<chrono::DateTime<Utc>>,
    fail_cancel_for: Mutex<Option<String>>,
    created_customers: Mutex<Vec<(String, String, String)>>,
    subscriptions: Mutex<Vec<RecordedSubscribe>>,
    cancelled_subscriptions: Mutex<Vec<String>>,
}

impl RecordingLifecycleBilling {
    fn new(valid_promo_codes: &[&str], trial_ends_at: Option<chrono::DateTime<Utc>>) -> Self {
        Self {
            refuses_to_subscribe: false,
            valid_promo_codes: valid_promo_codes.iter().map(|s| (*s).to_string()).collect(),
            trial_ends_at,
            fail_cancel_for: Mutex::new(None),
            created_customers: Mutex::new(Vec::new()),
            subscriptions: Mutex::new(Vec::new()),
            cancelled_subscriptions: Mutex::new(Vec::new()),
        }
    }
}

#[async_trait::async_trait]
impl BillingProvider for RecordingLifecycleBilling {
    async fn create_customer(&self, customer: NewCustomer<'_>) -> Result<String, BillingError> {
        let mut guard = self.created_customers.lock();
        let next = guard.len() + 1;
        guard.push((
            customer.id.to_string(),
            customer.name.to_string(),
            customer.email.to_string(),
        ));
        Ok(format!("cus_created_{next}"))
    }

    async fn subscribe_to_plan(
        &self,
        request: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        if self.refuses_to_subscribe {
            return Err(BillingError::StripeApi {
                status: 400,
                message: "No such price.".to_string(),
            });
        }
        let mut guard = self.subscriptions.lock();
        let next = guard.len() + 1;
        let priced_count = request
            .server_metered_plans
            .iter()
            .filter(|p| p.price().has_price_id())
            .count();
        guard.push(RecordedSubscribe {
            project_id: request.project_id.to_string(),
            customer_id: request.customer_id.to_string(),
            plan_name: request.plan.name().to_string(),
            is_yearly: request.is_yearly,
            quantity: request.quantity,
            trial_is_plans_trial: request.trial == Trial::PlansTrial,
            promo_code: request.promo_code.map(ToString::to_string),
            metered_plan_count: request.server_metered_plans.len(),
            priced_metered_plan_count: priced_count,
        });
        Ok(PlanSubscription {
            subscription_id: format!("sub_flat_{next}"),
            metered_subscription_id: format!("sub_metered_{next}"),
            trial_ends_at: self.trial_ends_at,
        })
    }

    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn is_promo_code_valid(&self, promo_code: &str) -> Result<bool, BillingError> {
        Ok(self.valid_promo_codes.iter().any(|c| c == promo_code))
    }

    async fn change_plan(
        &self,
        _: &str,
        _: &[SubscriptionItemSpec],
        _: &str,
    ) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn change_quantity(&self, _: &str, _: u64, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn add_or_update_metered_pricing(
        &self,
        _: &str,
        _: &MeteredPlanPrice,
        _: u64,
        _: MeteredUsageWriteOptions<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn pay_invoice(&self, _: &str) -> Result<InvoicePaymentResult, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn extend_trial(&self, _: &str, _: u32, _: i64) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn cancel_subscription(&self, subscription_id: &str) -> Result<(), BillingError> {
        self.cancelled_subscriptions
            .lock()
            .push(subscription_id.to_string());
        if self.fail_cancel_for.lock().as_deref() == Some(subscription_id) {
            return Err(BillingError::StripeApi {
                status: 404,
                message: "already canceled".to_string(),
            });
        }
        Ok(())
    }

    async fn get_customer_balance(&self, _: &str) -> Result<i64, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription_items(
        &self,
        _: &str,
    ) -> Result<Vec<SubscriptionItemSpec>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription(&self, _: &str) -> Result<BillingSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_subscription_status(&self, _: &str) -> Result<SubscriptionStatus, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn list_subscription_statuses(
        &self,
        _: Option<&str>,
        _: u32,
    ) -> Result<SubscriptionStatusPage, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_payment_methods(&self, _: &str) -> Result<Vec<PaymentMethod>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn has_payment_methods(&self, _: &str) -> Result<bool, BillingError> {
        Ok(true)
    }

    async fn set_default_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn make_payment_method_default(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn sync_subscription_payment_methods_with_customer_default(
        &self,
        _: &str,
    ) -> Result<Vec<String>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn delete_payment_method(&self, _: &str, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_setup_intent_secret(&self, _: &str) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_invoices(&self, _: &str) -> Result<Vec<Invoice>, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn get_invoice(&self, _: &str, _: &str) -> Result<Invoice, BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn void_invoice(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }

    async fn generate_invoice_and_charge_customer(
        &self,
        _: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
    }
}

/// `ProjectHooks` enforces SaaS plan/promo validation on create, provisions Stripe
/// customer & flat-fee/metered subscriptions before the project is written, which has
/// `planName` and subscription IDs without triggering 403 on `Project.planName`,
/// skips Stripe for marketplace projects, and cancels both subscriptions on delete.
#[tokio::test]
async fn project_hooks_run_saas_billing_lifecycle_on_create_and_delete() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    sqlx::query(r#"UPDATE "User" SET "name" = 'Ada Lovelace' WHERE "_id" = $1::uuid"#)
        .bind(ADA)
        .execute(&pool)
        .await?;

    let trial_end = Utc::now() + ChronoDuration::days(14);
    let billing = Arc::new(RecordingLifecycleBilling::new(&["SAVE20"], Some(trial_end)));
    let plans = SubscriptionPlans::from_env([
        (
            "SUBSCRIPTION_PLAN_FREE",
            "Free,price_free_m,price_free_y,0,0,1,0",
        ),
        (
            "SUBSCRIPTION_PLAN_BASIC",
            "Basic,price_basic_m,price_basic_y,10,100,2,7",
        ),
        (
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,3,14",
        ),
        (
            "SUBSCRIPTION_PLAN_SCALE",
            "Scale,price_scale_m,price_scale_y,99,990,4,14",
        ),
    ]);
    let billing_config = ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings::new(true, "sk_test_lifecycle", ""),
        subscription_plans: plans,
        billing_provider: Some(Arc::clone(&billing) as Arc<dyn BillingProvider>),
        cache: Some(Arc::new(LocalCacheBackend::new(64))),
        ..ProjectBillingConfig::default()
    };

    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_billing(
        &mut hooks,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        billing_config,
    )?;
    let mut cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    cfg.rbac.is_billing_enabled = true;
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;

    let mut create_props = InteractionProps::for_user(ADA, None::<&str>);
    create_props.is_multi_tenant_request = true;
    create_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });

    // 1. Missing paymentProviderPlanId is rejected.
    let missing_plan = svc
        .create(
            project_table,
            object(json!({ "name": "No Plan" })),
            &create_props,
            Vec::new(),
        )
        .await;
    assert_eq!(
        missing_plan.err(),
        Some(DbError::BadData(
            "Plan required to create the project.".to_string()
        ))
    );

    // 2. Unknown paymentProviderPlanId is rejected.
    let bad_plan = svc
        .create(
            project_table,
            object(json!({
                "name": "Bad Plan",
                "paymentProviderPlanId": "price_unknown"
            })),
            &create_props,
            Vec::new(),
        )
        .await;
    assert_eq!(
        bad_plan.err(),
        Some(DbError::BadData("Invalid plan.".to_string()))
    );

    // 3. Invalid promo code is rejected via BillingProvider::is_promo_code_valid.
    let bad_promo = svc
        .create(
            project_table,
            object(json!({
                "name": "Bad Promo",
                "paymentProviderPlanId": "price_growth_y",
                "paymentProviderPromoCode": "EXPIRED"
            })),
            &create_props,
            Vec::new(),
        )
        .await;
    assert_eq!(
        bad_promo.err(),
        Some(DbError::BadData("Invalid promo code.".to_string()))
    );

    // 4. Valid yearly Growth create provisions customer + flat-fee & metered subscriptions,
    //    resolves owner email/name from User, persists planName/subscription IDs/trialEndsAt.
    let created = svc
        .create(
            project_table,
            object(json!({
                "name": "Billed Co",
                "paymentProviderPlanId": "price_growth_y",
                "paymentProviderPromoCode": "SAVE20"
            })),
            &create_props,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = created
        .get("_id")
        .and_then(ou_db_pg::relation_id::read)
        .ok_or("created project _id")?;
    assert_eq!(
        created
            .get("paymentProviderCustomerId")
            .and_then(Value::as_str),
        Some("cus_created_1")
    );
    assert_eq!(
        created
            .get("paymentProviderSubscriptionId")
            .and_then(Value::as_str),
        Some("sub_flat_1")
    );
    assert_eq!(
        created
            .get("paymentProviderMeteredSubscriptionId")
            .and_then(Value::as_str),
        Some("sub_metered_1")
    );
    assert_eq!(
        created.get("planName").and_then(Value::as_str),
        Some("Growth")
    );

    assert_eq!(
        billing.created_customers.lock().clone(),
        vec![(
            project_id.clone(),
            "Billed Co".to_string(),
            "ada@example.com".to_string()
        )]
    );
    assert_eq!(
        billing.subscriptions.lock().clone(),
        vec![RecordedSubscribe {
            project_id: project_id.clone(),
            customer_id: "cus_created_1".to_string(),
            plan_name: "Growth".to_string(),
            is_yearly: true,
            quantity: 1,
            trial_is_plans_trial: true,
            promo_code: Some("SAVE20".to_string()),
            metered_plan_count: ProductType::ALL.len(),
            priced_metered_plan_count: ProductType::ALL.len(),
        }]
    );

    type ProjectBillingRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<i32>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<chrono::DateTime<Utc>>,
    );
    let (
        db_customer,
        db_sub,
        db_metered_sub,
        db_seats,
        db_plan_name,
        db_owner_email,
        db_owner_name,
        db_trial_ends_at,
    ): ProjectBillingRow = sqlx::query_as(
        r#"SELECT "paymentProviderCustomerId",
                  "paymentProviderSubscriptionId",
                  "paymentProviderMeteredSubscriptionId",
                  "paymentProviderSubscriptionSeats",
                  "planName",
                  "createdOwnerEmail",
                  "createdOwnerName",
                  "trialEndsAt"
           FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(db_customer.as_deref(), Some("cus_created_1"));
    assert_eq!(db_sub.as_deref(), Some("sub_flat_1"));
    assert_eq!(db_metered_sub.as_deref(), Some("sub_metered_1"));
    assert_eq!(db_seats, Some(1));
    assert_eq!(db_plan_name.as_deref(), Some("Growth"));
    assert_eq!(db_owner_email.as_deref(), Some("ada@example.com"));
    assert_eq!(db_owner_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(
        db_trial_ends_at.map(|dt| dt.timestamp()),
        Some(trial_end.timestamp())
    );

    // 5. Marketplace project skips Stripe customer & subscription creation.
    let mkt_created = svc
        .create(
            project_table,
            object(json!({
                "name": "Marketplace Co",
                "paymentProviderPlanId": "price_growth_m",
                "billingMarketplace": "aws"
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?
        .record;
    assert!(mkt_created
        .get("paymentProviderCustomerId")
        .is_none_or(Value::is_null));
    assert_eq!(billing.created_customers.lock().len(), 1);
    assert_eq!(billing.subscriptions.lock().len(), 1);

    // 6. Deleting the billed project cancels BOTH flat-fee and metered subscriptions;
    //    provider errors are logged non-fatally so deletion completes.
    *billing.fail_cancel_for.lock() = Some("sub_metered_1".to_string());
    let deleted = delete(&svc, "Project", &project_id, &InteractionProps::root()).await?;
    assert_eq!(deleted, Ok(1));
    assert_eq!(
        billing.cancelled_subscriptions.lock().clone(),
        vec!["sub_flat_1".to_string(), "sub_metered_1".to_string()]
    );

    Ok(())
}

/// How many projects there are, and how many of each kind of record that one starts with.
async fn projects_and_their_records(
    pool: &PgPool,
) -> Result<Vec<(&'static str, i64)>, sqlx::Error> {
    let mut counts = Vec::new();
    for table in [
        "Project",
        "MonitorStatus",
        "IncidentState",
        "IncidentSeverity",
        "AlertState",
        "AlertSeverity",
        "ScheduledMaintenanceState",
        "IncidentPostmortemStatus",
        "IncidentRole",
        "SecurityCasePriority",
        "SecurityCaseStatus",
        "NetworkSiteType",
        "NetworkDeviceRole",
        "SecurityLogSource",
        "SecurityTelemetrySource",
        "Team",
        "TeamPermission",
        "TeamMember",
    ] {
        let count = sqlx::AssertSqlSafe(format!(r#"SELECT COUNT(*) FROM "{table}""#));
        counts.push((table, sqlx::query_scalar(count).fetch_one(pool).await?));
    }
    Ok(counts)
}

/// The database takes a project and refuses one of the states it starts with: neither the project
/// nor any of its records is left (#18868). Made again, it has all of them.
#[tokio::test]
async fn a_project_is_made_whole_or_not_at_all() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let whole = json!({ "name": "Whole Co", "createdByUserId": ADA });
    let root = InteractionProps::root();
    let before = projects_and_their_records(&pool).await?;
    let refuses =
        r#"ALTER TABLE "IncidentState" ADD CONSTRAINT "refuses" CHECK ("name" <> 'Resolved')"#;
    sqlx::query(refuses).execute(&pool).await?;
    let failed = create(&svc, "Project", whole.clone(), &root).await?;
    assert!(failed.is_err(), "{failed:?}");
    assert_eq!(projects_and_their_records(&pool).await?, before);

    let takes = r#"ALTER TABLE "IncidentState" DROP CONSTRAINT "refuses""#;
    sqlx::query(takes).execute(&pool).await?;
    assert_eq!(create(&svc, "Project", whole, &root).await?, Ok(()));
    let after = projects_and_their_records(&pool).await?;
    for ((table, before), (_, after)) in before.iter().zip(&after) {
        assert!(after > before, "{table}");
    }
    // What its security sources are asked for begins with the project.
    let without_a_start: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM (SELECT "cursor" FROM "SecurityLogSource"
                                 UNION ALL SELECT "cursor" FROM "SecurityTelemetrySource") AS source
           WHERE "cursor" IS NULL"#,
    )
    .fetch_one(&pool)
    .await?;
    assert_eq!(without_a_start, 0);
    Ok(())
}

/// The payment provider is asked before a project is written: one that it cannot subscribe is not
/// made (#18868), and nobody becomes its customer for a name that no project can have.
#[tokio::test]
async fn a_project_that_cannot_be_subscribed_is_not_made() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let billing = Arc::new(RecordingLifecycleBilling {
        refuses_to_subscribe: true,
        ..RecordingLifecycleBilling::new(&[], None)
    });
    let config = ProjectBillingConfig {
        billing_enabled: true,
        billing_settings: BillingSettings::new(true, "sk_test_refusing", ""),
        subscription_plans: SubscriptionPlans::from_env([(
            "SUBSCRIPTION_PLAN_GROWTH",
            "Growth,price_growth_m,price_growth_y,22,220,3,14",
        )]),
        billing_provider: Some(Arc::clone(&billing) as Arc<dyn BillingProvider>),
        ..ProjectBillingConfig::default()
    };
    let mut hooks = PgHookRegistry::new();
    let (permissions, access) = (PermissionRefreshRelay::new(), AccessChangeRelay::new());
    register_model_hooks_with_billing(&mut hooks, permissions, access, config)?;
    let mut cfg = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    cfg.rbac.is_billing_enabled = true;
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let mut ada = InteractionProps::for_user(ADA, None::<&str>);
    ada.is_multi_tenant_request = true;
    ada.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
    });
    let project = |name: &str| json!({ "name": name, "paymentProviderPlanId": "price_growth_m" });
    let before = projects_and_their_records(&pool).await?;

    let nameless = create(&svc, "Project", project(&"n".repeat(1_000)), &ada).await?;
    assert!(matches!(nameless, Err(DbError::BadData(_))), "{nameless:?}");
    assert!(billing.created_customers.lock().is_empty());

    let refused = create(&svc, "Project", project("Refused Co"), &ada).await?;
    assert_eq!(refused, Err(DbError::BadData("No such price.".to_string())));
    assert_eq!(billing.created_customers.lock().len(), 1);
    assert_eq!(projects_and_their_records(&pool).await?, before);
    Ok(())
}

/// `#14486` Findings 1, 2, and 3: creating a project stamps prefixes, 8 AI switches,
/// security defaults, creator contact info, copies server default retention, seeds default
/// network site types / device roles / security sources, refuses blank or duplicate names
/// for the same creator, and enforces retention allowlists & switch prerequisites on update.
#[tokio::test]
async fn project_defaults_seeding_and_settings_validation_match_node() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;

    // Set server default retentions in GlobalConfig and profile details on Ada.
    sqlx::query(
        r#"UPDATE "GlobalConfig"
           SET "defaultIncidentRetentionInDays" = 90,
               "defaultAlertRetentionInDays" = 60"#,
    )
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "User"
           SET "name" = 'Ada Lovelace', "companyName" = 'Analytical Engines',
               "companyPhoneNumber" = '+14155550100'
           WHERE "_id" = $1::uuid"#,
    )
    .bind(ADA)
    .execute(&pool)
    .await?;

    let mut ada_props = InteractionProps::for_user(ADA, None::<&str>);
    ada_props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
    });

    // 1. Missing or blank name is refused.
    let blank_err = svc
        .create(
            project_table,
            object(json!({ "name": "   " })),
            &ada_props,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(blank_err, Err(DbError::BadData(ref msg)) if msg.contains("Give the project a name")),
        "expected blank name refusal, got {blank_err:?}"
    );

    // 2. Creating a project applies all defaults, copies server retention, and seeds lookup rows.
    let created = svc
        .create(
            project_table,
            object(json!({ "name": "Nova Systems" })),
            &ada_props,
            Vec::new(),
        )
        .await?
        .record;
    let project_id = created
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("created project id")?
        .to_string();

    type ProjectDefaultsRow = (
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<bool>,
        Option<i32>,
        Option<i32>,
        Option<String>,
        Option<String>,
    );
    let (
        inc_prefix,
        ie_prefix,
        alt_prefix,
        ae_prefix,
        sm_prefix,
        ai_inc_note,
        ai_alerts,
        sec_risk,
        trust_private,
        req_unique,
        inc_ret,
        alt_ret,
        owner_name,
        owner_company,
    ): ProjectDefaultsRow = sqlx::query_as(
        r#"SELECT "incidentNumberPrefix", "incidentEpisodeNumberPrefix",
                  "alertNumberPrefix", "alertEpisodeNumberPrefix",
                  "scheduledMaintenanceNumberPrefix",
                  "enableAutomaticIncidentInvestigation", "enableAiInsights",
                  "enableSecurityRiskCases", "securityTrustPrivateAddresses",
                  "requireUniqueNames",
                  "incidentRetentionInDays", "alertRetentionInDays",
                  "createdOwnerName", "createdOwnerCompanyName"
           FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(inc_prefix.as_deref(), Some("INC-"));
    assert_eq!(ie_prefix.as_deref(), Some("IE-"));
    assert_eq!(alt_prefix.as_deref(), Some("ALT-"));
    assert_eq!(ae_prefix.as_deref(), Some("AE-"));
    assert_eq!(sm_prefix.as_deref(), Some("SM-"));
    assert_eq!(ai_inc_note, Some(true));
    assert_eq!(ai_alerts, Some(true));
    assert_eq!(sec_risk, Some(true));
    assert_eq!(trust_private, Some(false));
    assert_eq!(req_unique, Some(true));
    assert_eq!(inc_ret, Some(90));
    assert_eq!(alt_ret, Some(60));
    assert_eq!(owner_name.as_deref(), Some("Ada Lovelace"));
    assert_eq!(owner_company.as_deref(), Some("Analytical Engines"));

    let site_types: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkSiteType" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    let device_roles: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "NetworkDeviceRole" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    let sec_log_sources: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityLogSource" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    let sec_telemetry_sources: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "SecurityTelemetrySource" WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert!(site_types >= 5, "expected seeded NetworkSiteType rows");
    assert!(device_roles >= 5, "expected seeded NetworkDeviceRole rows");
    assert!(
        sec_log_sources >= 1 && sec_telemetry_sources >= 1,
        "expected seeded SecurityLogSource and SecurityTelemetrySource rows"
    );

    // 3. Duplicate project name for the same creator is refused (case-insensitive).
    let dup_err = svc
        .create(
            project_table,
            object(json!({ "name": "  nova systems  " })),
            &ada_props,
            Vec::new(),
        )
        .await;
    assert!(
        matches!(
            dup_err,
            Err(DbError::NameTaken { ref message, .. })
                if message == "You already have a project with the same name. Choose another name."
        ),
        "expected duplicate name refusal, got {dup_err:?}"
    );

    // 4. Retention allowlist rejects 45 days and accepts 0 ("Forever" -> NULL) and 180.
    let root = InteractionProps::root();
    let bad_ret = update(
        &svc,
        "Project",
        &project_id,
        json!({ "incidentRetentionInDays": 45 }),
        &root,
    )
    .await?;
    assert!(bad_ret.is_err(), "45 days must be rejected");

    let clear_ret = update(
        &svc,
        "Project",
        &project_id,
        json!({ "incidentRetentionInDays": 0, "alertRetentionInDays": 180 }),
        &root,
    )
    .await?;
    assert_eq!(clear_ret, Ok(1));
    let (after_inc_ret, after_alt_ret): (Option<i32>, Option<i32>) = sqlx::query_as(
        r#"SELECT "incidentRetentionInDays", "alertRetentionInDays"
           FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(&project_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_inc_ret, Some(0));
    assert_eq!(after_alt_ret, Some(180));

    // 5. Switch prerequisites refuse turning on unworkable switches.
    for (field, needle) in [
        (
            "requireOnCallPolicyWhenDeclaringIncident",
            "active on-call policy",
        ),
        ("requireIncomingRequestSecret", "no incoming request secret"),
        (
            "requireApprovalForIncidentPublicNotes",
            "approves incident public notes",
        ),
    ] {
        let res = update(&svc, "Project", &project_id, json!({ field: true }), &root).await?;
        assert!(
            matches!(res, Err(DbError::BadData(ref msg)) if msg.contains(needle)),
            "expected prerequisite refusal containing '{needle}' for {field}, got {res:?}"
        );
    }

    Ok(())
}

/// The edition that is loaded, with no feature licensed.
#[derive(Debug)]
struct Edition {
    is_enterprise: bool,
}

impl EnterpriseFeatures for Edition {
    fn is_feature_active(&self, _feature: &str) -> bool {
        false
    }

    fn is_enterprise_edition(&self) -> bool {
        self.is_enterprise
    }
}

/// On the Enterprise Edition a new project watches its own audit log for security events: an API
/// key made there, a role changed. The Community Edition records no audit log (#17114).
#[tokio::test]
async fn a_new_project_watches_its_audit_log_on_the_enterprise_edition() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;
    let mut ada = InteractionProps::for_user(ADA, None::<&str>);
    ada.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: Vec::new(),
        global_permissions: vec!["User".to_string(), "CurrentUser".to_string()],
    });

    let everywhere = ["cloud-audit", "network-flows", "rum-sessions", "traces"];
    let with_audit_log = ["audit-log"].into_iter().chain(everywhere).collect();
    for (name, is_enterprise, expected) in [
        ("Community", false, everywhere.to_vec()),
        ("Enterprise", true, with_audit_log),
    ] {
        let mut hooks = PgHookRegistry::new();
        let deps = CoreHookDeps {
            enterprise_features: Some(Arc::new(Edition { is_enterprise })),
            ..CoreHookDeps::default()
        };
        register_model_hooks_with_deps(&mut hooks, deps)?;
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let created = PgService::new(executor, config)
            .create(
                project_table,
                object(json!({ "name": name })),
                &ada,
                Vec::new(),
            )
            .await?;
        let watched: Vec<(String, bool)> = sqlx::query_as(
            r#"SELECT "kind", "isEnabled" FROM "SecurityTelemetrySource"
               WHERE "projectId" = $1::uuid ORDER BY "kind""#,
        )
        .bind(created.record["_id"].as_str())
        .fetch_all(&pool)
        .await?;
        let expected: Vec<(String, bool)> = expected
            .into_iter()
            .map(|kind| (kind.to_string(), true))
            .collect();
        assert_eq!(watched, expected, "{name}");
    }
    Ok(())
}

/// `#14486` Finding 5: removing a user's last TeamMember row triggers `leave_project`,
/// cleaning up on-call schedule layers, escalation rules, non-ended overrides (preserving ended
/// ones), open incident roles (preserving resolved ones), owner rows, MCP grants, SSO consent,
/// workspace auth tokens, personal notification rows, disabling personal calendar feeds, and
/// rotating opted-in shared calendar feeds.
#[tokio::test]
async fn deleting_last_team_member_runs_leave_project_cleanup() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let root = InteractionProps::root();

    let team_id = Uuid::new_v4();
    let tm_bo_id = Uuid::new_v4();
    let tm_ada_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug", "shouldHaveAtLeastOneMember")
           VALUES ($1, 1, $2::uuid, 'SRE', 'sre-leave', true)"#,
    )
    .bind(team_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    for (tm_id, uid) in [(tm_ada_id, ADA), (tm_bo_id, BO)] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("_id", "version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES ($1, 1, $2::uuid, $3, $4::uuid, true)"#,
        )
        .bind(tm_id)
        .bind(PROJECT)
        .bind(team_id)
        .bind(uid)
        .execute(&pool)
        .await?;
    }

    // On-call policy, schedule, layer, layer user, escalation rule user, active & ended overrides.
    let policy_id = Uuid::new_v4();
    let schedule_id = Uuid::new_v4();
    let layer_id = Uuid::new_v4();
    let rule_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicy" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2::uuid, 'Primary', 'primary-leave')"#,
    )
    .bind(policy_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicySchedule" ("_id", "version", "projectId", "name", "slug",
           "currentUserIdOnRoster", "nextUserIdOnRoster")
           VALUES ($1, 1, $2::uuid, 'Sched', 'sched-leave', $3::uuid, $3::uuid)"#,
    )
    .bind(schedule_id)
    .bind(PROJECT)
    .bind(BO)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyScheduleLayer" ("_id", "version", "projectId",
           "onCallDutyPolicyScheduleId", "name", "order", "startsAt", "handOffTime",
           "rotation", "restrictionTimes")
           VALUES ($1, 1, $2::uuid, $3, 'Layer 1', 1, now(), now(), '{}'::jsonb, '{}'::jsonb)"#,
    )
    .bind(layer_id)
    .bind(PROJECT)
    .bind(schedule_id)
    .execute(&pool)
    .await?;
    for (uid, ord) in [(BO, 1_i32), (ADA, 2_i32)] {
        sqlx::query(
            r#"INSERT INTO "OnCallDutyPolicyScheduleLayerUser" ("_id", "version", "projectId",
               "onCallDutyPolicyScheduleId", "onCallDutyPolicyScheduleLayerId", "userId", "order")
               VALUES ($1, 1, $2::uuid, $3, $4, $5::uuid, $6)"#,
        )
        .bind(Uuid::new_v4())
        .bind(PROJECT)
        .bind(schedule_id)
        .bind(layer_id)
        .bind(uid)
        .bind(ord)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRule" ("_id", "version", "projectId",
           "onCallDutyPolicyId", "name", "order")
           VALUES ($1, 1, $2::uuid, $3, 'Rule 1', 1)"#,
    )
    .bind(rule_id)
    .bind(PROJECT)
    .bind(policy_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyEscalationRuleUser" ("_id", "version", "projectId",
           "onCallDutyPolicyId", "onCallDutyPolicyEscalationRuleId", "userId")
           VALUES ($1, 1, $2::uuid, $3, $4, $5::uuid)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(policy_id)
    .bind(rule_id)
    .bind(BO)
    .execute(&pool)
    .await?;

    let active_override_id = Uuid::new_v4();
    let ended_override_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OnCallDutyPolicyUserOverride" ("_id", "version", "projectId",
           "onCallDutyPolicyId", "overrideUserId", "startsAt", "endsAt")
           VALUES ($1, 1, $2::uuid, $3, $4::uuid, now() - interval '1 hour', now() + interval '2 hours'),
                  ($5, 1, $2::uuid, $3, $4::uuid, now() - interval '5 hours', now() - interval '1 hour')"#,
    )
    .bind(active_override_id)
    .bind(PROJECT)
    .bind(policy_id)
    .bind(BO)
    .bind(ended_override_id)
    .execute(&pool)
    .await?;

    // Personal calendar feed (should disable) + opted-in shared project feed (should rotate).
    let user_feed_id = Uuid::new_v4();
    let proj_feed_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserOnCallCalendarFeed" ("_id", "version", "projectId", "userId",
           "tokenHash", "tokenHint", "isEnabled")
           VALUES ($1, 1, $2::uuid, $3::uuid, 'old_user_hash', '1234', true)"#,
    )
    .bind(user_feed_id)
    .bind(PROJECT)
    .bind(BO)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectOnCallCalendarFeed" ("_id", "version", "projectId",
           "tokenHash", "tokenHint", "isEnabled", "rotateWhenMemberLeaves")
           VALUES ($1, 1, $2::uuid, 'old_proj_hash', '9999', true, true)"#,
    )
    .bind(proj_feed_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    // Open vs resolved incidents + IncidentMember + IncidentOwnerUser + WorkspaceUserAuthToken.
    let open_state_id = Uuid::new_v4();
    let resolved_state_id = Uuid::new_v4();
    let sev_id = Uuid::new_v4();
    let role_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncidentState" ("_id", "version", "projectId", "name", "slug", "color", "order", "isResolvedState")
           VALUES ($1, 1, $3::uuid, 'Open', 'open-lv', '#e74c3c', 1, false),
                  ($2, 1, $3::uuid, 'Resolved', 'resolved-lv', '#2ecc71', 2, true)"#,
    )
    .bind(open_state_id)
    .bind(resolved_state_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentSeverity" ("_id", "version", "projectId", "name", "slug", "color", "order")
           VALUES ($1, 1, $2::uuid, 'Sev1', 'sev1-lv', '#e74c3c', 1)"#,
    )
    .bind(sev_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncidentRole" ("_id", "version", "projectId", "name", "slug", "color")
           VALUES ($1, 1, $2::uuid, 'Commander', 'commander-lv', '#3498db')"#,
    )
    .bind(role_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let open_inc_id = Uuid::new_v4();
    let resolved_inc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
           "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1, 1, $3::uuid, 'Open Inc', 'open-inc-lv', $4, $6),
                  ($2, 1, $3::uuid, 'Closed Inc', 'closed-inc-lv', $5, $6)"#,
    )
    .bind(open_inc_id)
    .bind(resolved_inc_id)
    .bind(PROJECT)
    .bind(open_state_id)
    .bind(resolved_state_id)
    .bind(sev_id)
    .execute(&pool)
    .await?;
    for inc_id in [open_inc_id, resolved_inc_id] {
        sqlx::query(
            r#"INSERT INTO "IncidentMember" ("_id", "version", "projectId", "incidentId", "userId", "incidentRoleId")
               VALUES ($1, 1, $2::uuid, $3, $4::uuid, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(PROJECT)
        .bind(inc_id)
        .bind(BO)
        .bind(role_id)
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "IncidentOwnerUser" ("_id", "version", "projectId", "incidentId", "userId", "isOwnerNotified")
               VALUES ($1, 1, $2::uuid, $3, $4::uuid, false)"#,
        )
        .bind(Uuid::new_v4())
        .bind(PROJECT)
        .bind(inc_id)
        .bind(BO)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "WorkspaceUserAuthToken" ("_id", "version", "projectId", "userId",
           "workspaceType", "workspaceUserId", "authToken", "miscData")
           VALUES ($1, 1, $2::uuid, $3::uuid, 'Slack', 'U12345', 'xoxb-test-token', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(BO)
    .execute(&pool)
    .await?;

    // Delete Bo's TeamMember row through PgService -> fires TeamMemberHooks::on_delete_success -> leave_project.
    let res = delete(&svc, "TeamMember", &tm_bo_id.to_string(), &root).await?;
    assert_eq!(res, Ok(1));

    // Verify Bo's layer user was removed & Ada resequenced to order 1.
    let remaining_layer_users: Vec<(Uuid, Option<i32>)> = sqlx::query_as(
        r#"SELECT "userId", "order" FROM "OnCallDutyPolicyScheduleLayerUser"
           WHERE "onCallDutyPolicyScheduleLayerId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(layer_id)
    .fetch_all(&pool)
    .await?;
    assert_eq!(
        remaining_layer_users,
        vec![(Uuid::parse_str(ADA)?, Some(1))]
    );

    // No one here works out who is on call now: the schedule is due for the job that does, which
    // tells whoever comes on call by who the stored roster still names. Its calendars, kept under
    // its version, show the change at once.
    let (on_roster, is_due, version): (Option<Uuid>, bool, i32) = sqlx::query_as(
        r#"SELECT "currentUserIdOnRoster", "rosterRefreshDueAt" IS NOT NULL, "shiftConfigVersion"
           FROM "OnCallDutyPolicySchedule" WHERE "_id" = $1"#,
    )
    .bind(schedule_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        (on_roster, is_due, version),
        (Some(Uuid::parse_str(BO)?), true, 1)
    );

    // Escalation rule user deleted.
    let rule_users: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "OnCallDutyPolicyEscalationRuleUser"
           WHERE "userId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(BO)
    .fetch_one(&pool)
    .await?;
    assert_eq!(rule_users, 0);

    // Active override deleted; ended override preserved.
    let surviving_overrides: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "_id" FROM "OnCallDutyPolicyUserOverride"
           WHERE "overrideUserId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(BO)
    .fetch_all(&pool)
    .await?;
    assert_eq!(surviving_overrides, vec![ended_override_id]);

    // Personal feed disabled; shared feed rotated with old hash saved as previousTokenHash.
    let user_feed_enabled: bool =
        sqlx::query_scalar(r#"SELECT "isEnabled" FROM "UserOnCallCalendarFeed" WHERE "_id" = $1"#)
            .bind(user_feed_id)
            .fetch_one(&pool)
            .await?;
    assert!(!user_feed_enabled);

    let (proj_hash, prev_hash): (Option<String>, Option<String>) = sqlx::query_as(
        r#"SELECT "tokenHash", "previousTokenHash" FROM "ProjectOnCallCalendarFeed" WHERE "_id" = $1"#,
    )
    .bind(proj_feed_id)
    .fetch_one(&pool)
    .await?;
    assert_ne!(proj_hash.as_deref(), Some("old_proj_hash"));
    assert_eq!(prev_hash.as_deref(), Some("old_proj_hash"));

    // Open incident role & owner removed; resolved incident role & owner preserved.
    let surviving_roles: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "IncidentMember" WHERE "userId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(BO)
    .fetch_all(&pool)
    .await?;
    assert_eq!(surviving_roles, vec![resolved_inc_id]);

    let surviving_owners: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "incidentId" FROM "IncidentOwnerUser" WHERE "userId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(BO)
    .fetch_all(&pool)
    .await?;
    assert_eq!(surviving_owners, vec![resolved_inc_id]);

    // WorkspaceUserAuthToken removed.
    let ws_tokens: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "WorkspaceUserAuthToken" WHERE "userId" = $1::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(BO)
    .fetch_one(&pool)
    .await?;
    assert_eq!(ws_tokens, 0);

    Ok(())
}

/// `#14406` Finding 3 (+ `MonitorGroup` delete from Finding 1) & `#14421` Finding 7 (`Probe`/`AIAgent` icons):
/// refuse deleting in-use profiles/templates/secrets/sites/endpoints/cloud connections/reconciliation checks,
/// clean up `StatusPageResource` rows on `MonitorGroup` delete, and mark `Probe`/`AIAgent` icons public.
#[tokio::test]
async fn delete_guards_monitor_group_cleanup_and_public_icon_hooks_work() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let root = InteractionProps::root();
    let ada = owner(ADA);

    // 1. IncomingRequestSecret: refuse deleting last covering secret while Project requires one.
    let secret_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecret" ("_id", "version", "projectId", "name", "secretValue", "monitorAccess")
           VALUES ($1, 1, $2::uuid, 'Prod Secret', 'sec_12345', 'All Monitors')"#,
    )
    .bind(secret_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let del_secret = delete(&svc, "IncomingRequestSecret", &secret_id.to_string(), &ada).await?;
    assert!(
        matches!(del_secret, Err(DbError::BadData(ref msg)) if msg.contains("last incoming request secret")),
        "expected last-secret refusal, got {del_secret:?}"
    );

    // 2. NetworkSiteType & NetworkSite: refuse deleting while child exists.
    let parent_type_id = Uuid::new_v4();
    let child_type_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug", "order")
           VALUES ($1, 1, $2::uuid, 'Region', 'region-dg', 1)"#,
    )
    .bind(parent_type_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "version", "projectId", "name", "slug", "order", "parentNetworkSiteTypeId")
           VALUES ($1, 1, $2::uuid, 'DC', 'dc-dg', 2, $3)"#,
    )
    .bind(child_type_id)
    .bind(PROJECT)
    .bind(parent_type_id)
    .execute(&pool)
    .await?;
    let del_parent_type =
        delete(&svc, "NetworkSiteType", &parent_type_id.to_string(), &ada).await?;
    assert!(
        del_parent_type.is_err(),
        "parent site type with child type must be refused"
    );

    let parent_site_id = Uuid::new_v4();
    let child_site_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug",
           "networkSiteTypeId", "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent")
           VALUES ($1, 1, $2::uuid, 'US-East', 'us-east-dg', $3, 'Worst', now(), 50)"#,
    )
    .bind(parent_site_id)
    .bind(PROJECT)
    .bind(child_type_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug",
           "networkSiteTypeId", "parentSiteId", "healthRollupPolicy", "nextRollupDueAt", "offlineThresholdPercent")
           VALUES ($1, 1, $2::uuid, 'Rack 1', 'rack-1-dg', $3, $4, 'Worst', now(), 50)"#,
    )
    .bind(child_site_id)
    .bind(PROJECT)
    .bind(child_type_id)
    .bind(parent_site_id)
    .execute(&pool)
    .await?;
    let del_parent_site = delete(&svc, "NetworkSite", &parent_site_id.to_string(), &ada).await?;
    assert!(
        del_parent_site.is_err(),
        "parent site with child site must be refused"
    );

    // 3. DatabaseServerEndpoint: refuse non-root delete of primary endpoint.
    let db_srv_id = Uuid::new_v4();
    let ep_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
           "databaseIdentifier", "dbSystem", "aiRemediationMode", "isAiInvestigationEnabled", "isArchived")
           VALUES ($1, 1, $2::uuid, 'Main PG', 'main-pg-dg', 'main-pg-ident', 'PostgreSQL', 'Manual', false, false)"#,
    )
    .bind(db_srv_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "DatabaseServerEndpoint" ("_id", "version", "projectId", "databaseServerId",
           "endpoint", "isPrimary")
           VALUES ($1, 1, $2::uuid, $3, 'db.internal:5432', true)"#,
    )
    .bind(ep_id)
    .bind(PROJECT)
    .bind(db_srv_id)
    .execute(&pool)
    .await?;
    let del_primary_ep = delete(&svc, "DatabaseServerEndpoint", &ep_id.to_string(), &ada).await?;
    assert!(
        del_primary_ep.is_err(),
        "non-root delete of primary endpoint must be refused"
    );

    // 4. BackupRun: refuse non-root delete.
    let backup_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "BackupRun" ("_id", "version", "kind", "status", "trigger",
           "includesPostgres", "includesClickhouse")
           VALUES ($1, 1, 'Backup', 'Completed', 'Manual', true, false)"#,
    )
    .bind(backup_id)
    .execute(&pool)
    .await?;
    let del_backup = delete(&svc, "BackupRun", &backup_id.to_string(), &ada).await?;
    assert!(
        del_backup.is_err(),
        "non-root BackupRun delete must be refused"
    );

    // 5. MonitorGroup delete cleans up StatusPageResource rows referencing it (`#14406` Finding 1).
    let sp_id = Uuid::new_v4();
    let mg_id = Uuid::new_v4();
    let spr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2::uuid, 'Status', 'status-dg')"#,
    )
    .bind(sp_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorGroup" ("_id", "version", "projectId", "name", "slug")
           VALUES ($1, 1, $2::uuid, 'API Group', 'api-group-dg')"#,
    )
    .bind(mg_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId",
           "monitorGroupId", "displayName", "order")
           VALUES ($1, 1, $2::uuid, $3, $4, 'API', 1)"#,
    )
    .bind(spr_id)
    .bind(PROJECT)
    .bind(sp_id)
    .bind(mg_id)
    .execute(&pool)
    .await?;
    let del_mg = delete(&svc, "MonitorGroup", &mg_id.to_string(), &root).await?;
    assert_eq!(del_mg, Ok(1));
    let remaining_spr: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "StatusPageResource" WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(spr_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        remaining_spr, 0,
        "StatusPageResource must be cleaned up on MonitorGroup delete"
    );

    // 6. Probe & AIAgent icon files are marked public on create/update (`#14421` Finding 7).
    let probe_icon_id = Uuid::new_v4();
    let agent_icon_id = Uuid::new_v4();
    for (fid, name) in [(probe_icon_id, "probe.png"), (agent_icon_id, "agent.png")] {
        sqlx::query(
            r#"INSERT INTO "File" ("_id", "version", "projectId", "name", "file", "fileType", "slug", "isPublic")
               VALUES ($1, 1, $2::uuid, $3, $4, 'image/png', $3, false)"#,
        )
        .bind(fid)
        .bind(PROJECT)
        .bind(name)
        .bind(vec![1_u8, 2, 3])
        .execute(&pool)
        .await?;
    }
    let probe_res = create(
        &svc,
        "Probe",
        json!({
            "projectId": PROJECT,
            "name": "EU Probe",
            "slug": "eu-probe-dg",
            "key": "probe-key-123",
            "probeVersion": "1.0.0",
            "isGlobalProbe": false,
            "shouldAutoEnableProbeOnNewMonitors": false,
            "iconFileId": probe_icon_id.to_string(),
        }),
        &root,
    )
    .await?;
    assert!(probe_res.is_ok(), "Probe create failed: {probe_res:?}");

    let agent_res = create(
        &svc,
        "AIAgent",
        json!({
            "projectId": PROJECT,
            "name": "Triage Bot",
            "slug": "triage-bot-dg",
            "key": "agent-key-123",
            "aiAgentVersion": "1.0.0",
            "isDefault": false,
            "isGlobalAIAgent": false,
            "iconFileId": agent_icon_id.to_string(),
        }),
        &root,
    )
    .await?;
    assert!(agent_res.is_ok(), "AIAgent create failed: {agent_res:?}");

    let probe_icon_public: bool =
        sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(probe_icon_id)
            .fetch_one(&pool)
            .await?;
    let agent_icon_public: bool =
        sqlx::query_scalar(r#"SELECT "isPublic" FROM "File" WHERE "_id" = $1"#)
            .bind(agent_icon_id)
            .fetch_one(&pool)
            .await?;
    assert!(probe_icon_public, "Probe iconFileId must be marked public");
    assert!(
        agent_icon_public,
        "AIAgent iconFileId must be marked public"
    );

    Ok(())
}

/// While the server lets only its admins create projects (`disableUserProjectCreation`), anybody
/// else's new project is refused in Node's words and nothing is written; a master admin still
/// creates one, and once the setting is off everybody may again.
#[tokio::test]
async fn only_master_admins_create_projects_while_the_server_says_so() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let svc = service(&pool)?;
    let project_table = ou_db_pg::metadata::find_table("Project").ok_or("Project table")?;
    let set_closed = |closed: bool| {
        let pool = pool.clone();
        async move {
            sqlx::query(
                r#"INSERT INTO "GlobalConfig" ("_id", "version", "disableUserProjectCreation")
                   VALUES ('00000000-0000-0000-0000-000000000000'::uuid, 1, $1)
                   ON CONFLICT ("_id") DO UPDATE SET "disableUserProjectCreation" = $1"#,
            )
            .bind(closed)
            .execute(&pool)
            .await
        }
    };
    set_closed(true).await?;
    sqlx::query(r#"UPDATE "User" SET "isMasterAdmin" = true WHERE "_id" = $1::uuid"#)
        .bind(BO)
        .execute(&pool)
        .await?;
    let signed_in = |user: &str| {
        let mut props = InteractionProps::for_user(user, None::<&str>);
        props.is_multi_tenant_request = true;
        props.user_global_access_permission = Some(UserGlobalAccessPermission {
            project_ids: Vec::new(),
            global_permissions: vec!["CurrentUser".to_string(), "User".to_string()],
        });
        props
    };
    let projects_named = |name: &'static str| {
        let pool = pool.clone();
        async move {
            sqlx::query_scalar::<_, i64>(r#"SELECT COUNT(*) FROM "Project" WHERE "name" = $1"#)
                .bind(name)
                .fetch_one(&pool)
                .await
        }
    };

    let refused = svc
        .create(
            project_table,
            object(json!({ "name": "Closed Co" })),
            &signed_in(ADA),
            Vec::new(),
        )
        .await;
    match refused {
        Err(DbError::NotAuthorized(message)) => assert_eq!(
            message,
            ou_domain_core::project_defaults::PROJECT_CREATION_RESTRICTED_MESSAGE
        ),
        other => return Err(format!("expected the refusal, got {:?}", other.err()).into()),
    }
    assert_eq!(projects_named("Closed Co").await?, 0);

    // A master admin, by their account, still creates projects.
    svc.create(
        project_table,
        object(json!({ "name": "Admin Co" })),
        &signed_in(BO),
        Vec::new(),
    )
    .await?;
    assert_eq!(projects_named("Admin Co").await?, 1);

    set_closed(false).await?;
    svc.create(
        project_table,
        object(json!({ "name": "Open Co" })),
        &signed_in(ADA),
        Vec::new(),
    )
    .await?;
    assert_eq!(projects_named("Open Co").await?, 1);
    Ok(())
}

#[tokio::test]
async fn backup_run_scim_invite_endpoint_secret_and_hard_delete_hooks() -> TestResult {
    let Some((_database, pool)) = database().await? else {
        return Ok(());
    };
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    ou_domain_core::network_rules::register_network_rule_hooks(&mut hooks)?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );
    let find = |name: &str| {
        ou_db_pg::find_table(name).ok_or_else(|| format!("missing table descriptor {name}"))
    };

    // 1. BackupRunWriteHooks: MasterAdmin (passes RBAC, is_root=false) is refused on create,
    //    update, and delete with BACKUP_RUN_WRITE_REFUSED_MESSAGE; root succeeds on all three.
    let backup_tbl = find("BackupRun")?;
    let mut master = InteractionProps::for_user(ADA, None::<&str>);
    master.is_master_admin = true;
    let backup_data = object(json!({
        "kind": "Backup",
        "status": "Completed",
        "trigger": "Manual",
        "includesPostgres": true,
        "includesClickhouse": false,
    }));
    let c_err = svc
        .create(backup_tbl, backup_data.clone(), &master, Vec::new())
        .await;
    assert!(
        matches!(c_err, Err(DbError::BadData(ref m)) if m.contains("Settings > Backups")),
        "master admin BackupRun create must be refused: {c_err:?}"
    );
    let created_backup = svc
        .create(
            backup_tbl,
            backup_data,
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let backup_id = Uuid::parse_str(
        created_backup
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing backup _id")?,
    )?;

    let u_err = svc
        .update_one_by_id(
            backup_tbl,
            backup_id,
            object(json!({ "status": "Failed" })),
            None,
            &master,
        )
        .await;
    assert!(
        matches!(u_err, Err(DbError::BadData(ref m)) if m.contains("Settings > Backups")),
        "master admin BackupRun update must be refused: {u_err:?}"
    );
    svc.update_one_by_id(
        backup_tbl,
        backup_id,
        object(json!({ "status": "Failed" })),
        None,
        &InteractionProps::root(),
    )
    .await?;

    let d_err = svc
        .delete_by(backup_tbl, ou_db_pg::DeleteBy::by_id(backup_id, master))
        .await;
    assert!(
        matches!(d_err, Err(DbError::BadData(ref m)) if m.contains("Settings > Backups")),
        "master admin BackupRun delete must be refused: {d_err:?}"
    );
    svc.delete_by(
        backup_tbl,
        ou_db_pg::DeleteBy::by_id(backup_id, InteractionProps::root()),
    )
    .await?;

    // 2. TeamMemberHooks::on_before_create refuses non-root invites when SCIM Push Groups is enabled.
    let team_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Team" ("_id", "projectId", "name", "slug", "version")
           VALUES ($1, $2::uuid, 'Engineering', 'eng-scim', 1)"#,
    )
    .bind(team_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "ProjectSCIM" (
               "_id", "projectId", "name", "bearerToken",
               "autoProvisionUsers", "autoDeprovisionUsers", "enablePushGroups", "version"
           ) VALUES ($1, $2::uuid, 'Okta', 'tok-scim', true, true, true, 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let tm_tbl = find("TeamMember")?;
    let invite_err = svc
        .create(
            tm_tbl,
            object(json!({
                "projectId": PROJECT,
                "teamId": team_id.to_string(),
                "userId": BO,
            })),
            &owner(ADA),
            Vec::new(),
        )
        .await;
    assert!(
        matches!(invite_err, Err(DbError::BadData(ref m)) if m == ou_domain_core::hooks::SCIM_PUSH_GROUPS_INVITE_MESSAGE),
        "SCIM Push Groups must block non-root TeamMember create: {invite_err:?}"
    );

    // 3. NetworkEndpointHooks::on_create_permitted stamps editedAt for non-root, leaves NULL for root.
    let dev_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "projectId", "name", "slug", "hostname", "nextPollAt",
               "isPollingEnabled", "isArchived", "autoApplyVendorHealthTemplate",
               "collectEndpoints", "walkInterfaces", "version"
           ) VALUES ($1, $2::uuid, 'Switch 1', 'switch-1', 'sw1.local', now(), false, false, false, false, false, 1)"#,
    )
    .bind(dev_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let ep_tbl = find("NetworkEndpoint")?;
    let ep_root = Uuid::new_v4();
    let mut ep_admin = owner(ADA);
    ep_admin.is_master_admin = true;
    let created_ep_user = svc
        .create(
            ep_tbl,
            object(json!({
                "projectId": PROJECT,
                "attachedNetworkDeviceId": dev_id.to_string(),
                "macAddress": "aa:bb:cc:dd:ee:01",
            })),
            &ep_admin,
            Vec::new(),
        )
        .await?;
    let ep_user = Uuid::parse_str(
        created_ep_user
            .record
            .get("_id")
            .and_then(Value::as_str)
            .ok_or("missing ep_user _id")?,
    )?;
    svc.create(
        ep_tbl,
        object(json!({
            "_id": ep_root.to_string(),
            "projectId": PROJECT,
            "attachedNetworkDeviceId": dev_id.to_string(),
            "macAddress": "aa:bb:cc:dd:ee:02",
        })),
        &InteractionProps::root(),
        Vec::new(),
    )
    .await?;
    let user_edited: bool = sqlx::query_scalar(
        r#"SELECT "editedAt" IS NOT NULL FROM "NetworkEndpoint" WHERE "_id" = $1"#,
    )
    .bind(ep_user)
    .fetch_one(&pool)
    .await?;
    let root_edited: bool = sqlx::query_scalar(
        r#"SELECT "editedAt" IS NOT NULL FROM "NetworkEndpoint" WHERE "_id" = $1"#,
    )
    .bind(ep_root)
    .fetch_one(&pool)
    .await?;
    assert!(
        user_edited,
        "non-root NetworkEndpoint create must stamp editedAt"
    );
    assert!(
        !root_edited,
        "root NetworkEndpoint create must leave editedAt NULL"
    );

    // 4. IncomingRequestSecret count_covering_secrets_excluding with SpecificMonitors + SpecificLabels
    //    secrets, followed by hard_delete_by across all hooks implementing on_hard_delete_success.
    let status_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let mp_id = Uuid::new_v4();
    let label_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "priority",
               "isOperationalState", "isOfflineState", "isArchived", "version"
           ) VALUES ($1, $2::uuid, 'Up', 'up-hd', '#00ff00', 1, true, false, false, 1)"#,
    )
    .bind(status_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "disableActiveMonitoring", "disableActiveMonitoringBecauseOfManualIncident",
               "disableActiveMonitoringBecauseOfScheduledMaintenanceEvent", "isArchived",
               "isOwnerNotifiedOfResourceCreation", "keepMonitoringDuringIncidents",
               "keepResponseContent", "version"
           ) VALUES ($1, $2::uuid, 'Mon', 'mon-hd', 'Incoming Request', $3, false, false, false, false, false, false, false, 1)"#,
    )
    .bind(mon_id)
    .bind(PROJECT)
    .bind(status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" (
               "_id", "name", "slug", "key", "probeVersion", "isGlobalProbe",
               "shouldAutoEnableProbeOnNewMonitors", "version"
           ) VALUES ($1, 'Probe HD', 'probe-hd', 'key-hd', '1.0', false, false, 1)"#,
    )
    .bind(probe_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "projectId", "monitorId", "probeId", "isEnabled", "version")
           VALUES ($1, $2::uuid, $3, $4, true, 1)"#,
    )
    .bind(mp_id)
    .bind(PROJECT)
    .bind(mon_id)
    .bind(probe_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version")
           VALUES ($1, $2::uuid, 'Prod', 'prod-hd', '#112233', 1)"#,
    )
    .bind(label_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let sec1 = Uuid::new_v4();
    let sec2 = Uuid::new_v4();
    for (sid, name, access) in [
        (sec1, "SecMon", "Specific Monitors"),
        (sec2, "SecLbl", "Monitors With Labels"),
    ] {
        sqlx::query(
            r#"INSERT INTO "IncomingRequestSecret" ("_id", "projectId", "name", "secretValue", "monitorAccess", "version")
               VALUES ($1, $2::uuid, $3, 'sec-val', $4, 1)"#,
        )
        .bind(sid)
        .bind(PROJECT)
        .bind(name)
        .bind(access)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecretMonitor" ("incomingRequestSecretId", "monitorId") VALUES ($1, $2)"#,
    )
    .bind(sec1)
    .bind(mon_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "IncomingRequestSecretLabel" ("incomingRequestSecretId", "labelId") VALUES ($1, $2)"#,
    )
    .bind(sec2)
    .bind(label_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "requireIncomingRequestSecret" = true WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let sec_tbl = find("IncomingRequestSecret")?;
    // First covering secret can be hard-deleted because sec2 still covers.
    svc.hard_delete_by(
        sec_tbl,
        ou_db_pg::DeleteBy::by_id(sec1, InteractionProps::root()),
    )
    .await?;
    // Deleting the last covering secret is refused even as non-root.
    let last_sec_err = svc
        .delete_by(sec_tbl, ou_db_pg::DeleteBy::by_id(sec2, owner(ADA)))
        .await;
    assert!(
        last_sec_err.is_err(),
        "deleting last covering secret must be refused"
    );

    // Exercise on_hard_delete_success across remaining core hooks.
    let cc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version")
           VALUES ($1, $2::uuid, 'AWS HD', 'AWS', true, '{}', 1)"#,
    )
    .bind(cc_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let ncc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkControllerConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version")
           VALUES ($1, $2::uuid, 'Ctrl HD', 'Meraki', true, '{}', 1)"#,
    )
    .bind(ncc_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let dmc_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "DeviceManagementConnection" ("_id", "projectId", "name", "provider", "isEnabled", "secrets", "version")
           VALUES ($1, $2::uuid, 'MDM HD', 'Jamf', true, '{}', 1)"#,
    )
    .bind(dmc_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let nst_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSiteType" ("_id", "projectId", "name", "slug", "isUnitLevel", "version")
           VALUES ($1, $2::uuid, 'SiteType HD', 'st-hd', false, 1)"#,
    )
    .bind(nst_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let ns_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkSite" (
               "_id", "projectId", "name", "slug", "healthRollupPolicy", "nextRollupDueAt",
               "offlineThresholdPercent", "shouldAlertWhenUnhealthy", "version"
           ) VALUES ($1, $2::uuid, 'Site HD', 'ns-hd', 'AnyUnhealthy', now(), 50, false, 1)"#,
    )
    .bind(ns_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    let unr_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "UserNotificationRule" (
               "_id", "projectId", "userId", "ruleType", "notifyAfterMinutes",
               "repeatEveryMinutes", "pushNotificationLevel", "version"
           ) VALUES ($1, $2::uuid, $3::uuid, 'When incident created', 0, 0, 'Critical', 1)"#,
    )
    .bind(unr_id)
    .bind(PROJECT)
    .bind(ADA)
    .execute(&pool)
    .await?;
    let tm_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" ("_id", "projectId", "teamId", "userId", "hasAcceptedInvitation", "version")
           VALUES ($1, $2::uuid, $3, $4::uuid, true, 1)"#,
    )
    .bind(tm_id)
    .bind(PROJECT)
    .bind(team_id)
    .bind(ADA)
    .execute(&pool)
    .await?;
    let proj2 = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
           VALUES ($1, 'Hard Delete Proj', 'hd-proj', 1)"#,
    )
    .bind(proj2)
    .execute(&pool)
    .await?;

    for (table_name, row_id) in [
        ("CloudConnection", cc_id),
        ("NetworkControllerConnection", ncc_id),
        ("DeviceManagementConnection", dmc_id),
        ("NetworkSiteType", nst_id),
        ("NetworkSite", ns_id),
        ("MonitorProbe", mp_id),
        ("UserNotificationRule", unr_id),
        ("TeamMember", tm_id),
        ("Project", proj2),
    ] {
        let tbl = find(table_name)?;
        let deleted = svc
            .hard_delete_by(
                tbl,
                ou_db_pg::DeleteBy::by_id(row_id, InteractionProps::root()),
            )
            .await?;
        assert_eq!(deleted, 1, "hard_delete_by failed on {table_name}");
    }

    Ok(())
}

/// Unblocking a project or restoring its subscription status through `ProjectHooks` makes
/// set-aside probe rows due immediately and wakes their probes, while leaving far-future rows and
/// already-served projects untouched (`ProjectsServedAgain`, #12697, #21224).
#[tokio::test]
async fn project_hooks_unblock_and_reactivate_resume_set_aside_probe_work() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    let cache = Arc::new(LocalCacheBackend::new(128));
    let mut hooks = PgHookRegistry::new();
    register_model_hooks_with_billing(
        &mut hooks,
        PermissionRefreshRelay::new(),
        AccessChangeRelay::new(),
        ProjectBillingConfig {
            cache: Some(Arc::clone(&cache) as Arc<dyn CacheBackend>),
            pool: Some(pool.clone()),
            ..ProjectBillingConfig::default()
        },
    )?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    );

    let probe_id = Uuid::new_v4();
    let status_id = Uuid::new_v4();
    let mon_id = Uuid::new_v4();
    let set_aside_mp = Uuid::new_v4();
    let far_future_mp = Uuid::new_v4();
    let dev_id = Uuid::new_v4();
    let set_aside_at = Utc::now() + ChronoDuration::minutes(15);
    let far_future_at = Utc::now() + ChronoDuration::hours(2);

    sqlx::query(
        r#"INSERT INTO "Probe" (
               "_id", "name", "slug", "key", "probeVersion", "isGlobalProbe",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, 'ResumeProbe', $2, 'k', '1.0.0', TRUE, NOW(), NOW(), 1)"#,
    )
    .bind(probe_id)
    .bind(format!("rp-{}", probe_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" (
               "_id", "projectId", "name", "slug", "color", "priority",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2::uuid, 'Operational', 'operational', '#00ff00', 1, NOW(), NOW(), 1)"#,
    )
    .bind(status_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" (
               "_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId",
               "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2::uuid, 'Web', 'web', 'Website', $3, NOW(), NOW(), 1)"#,
    )
    .bind(mon_id)
    .bind(PROJECT)
    .bind(status_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" (
               "_id", "projectId", "monitorId", "probeId", "isEnabled",
               "nextPingAt", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2::uuid, $3, $4, TRUE, $5, NOW(), NOW(), 1)"#,
    )
    .bind(set_aside_mp)
    .bind(PROJECT)
    .bind(mon_id)
    .bind(probe_id)
    .bind(set_aside_at)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" (
               "_id", "projectId", "monitorId", "probeId", "isEnabled",
               "nextPingAt", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2::uuid, $3, $4, TRUE, $5, NOW(), NOW(), 1)"#,
    )
    .bind(far_future_mp)
    .bind(PROJECT)
    .bind(mon_id)
    .bind(probe_id)
    .bind(far_future_at)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" (
               "_id", "projectId", "probeId", "name", "slug", "hostname",
               "nextPollAt", "createdAt", "updatedAt", "version"
           ) VALUES ($1, $2::uuid, $3, 'rtr1', 'rtr1', '10.0.0.1', $4, NOW(), NOW(), 1)"#,
    )
    .bind(dev_id)
    .bind(PROJECT)
    .bind(probe_id)
    .bind(set_aside_at)
    .execute(&pool)
    .await?;

    // 1. Updating an already-served project (isBlocked: false -> false) leaves probe rows alone.
    let noop = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "isBlocked": false }),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(noop, Ok(1));
    let still_set_aside: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(set_aside_mp)
            .fetch_one(&pool)
            .await?;
    assert!(still_set_aside > Utc::now() + ChronoDuration::minutes(10));
    let pending_key = probe_pending_work::key_for(&probe_id.to_string());
    assert!(cache.get(&pending_key).await?.is_none());

    // 2. Block then unblock the project via ProjectHooks -> set-aside rows become due immediately,
    // far-future row keeps its schedule, and probe is woken in cache.
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = TRUE WHERE "_id" = $1::uuid"#)
        .bind(PROJECT)
        .execute(&pool)
        .await?;
    let unblocked = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "isBlocked": false }),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(unblocked, Ok(1));

    let resumed_mp: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(set_aside_mp)
            .fetch_one(&pool)
            .await?;
    assert!(resumed_mp <= Utc::now() + ChronoDuration::seconds(5));
    let kept_future: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(far_future_mp)
            .fetch_one(&pool)
            .await?;
    assert!(kept_future > Utc::now() + ChronoDuration::minutes(90));
    let resumed_dev: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPollAt" FROM "NetworkDevice" WHERE "_id" = $1"#)
            .bind(dev_id)
            .fetch_one(&pool)
            .await?;
    assert!(resumed_dev <= Utc::now() + ChronoDuration::seconds(5));
    assert!(cache.get(&pending_key).await?.is_some());

    // 3. Restoring an unpaid subscription status via ProjectHooks also resumes set-aside work.
    cache.delete(&pending_key).await?;
    let second_set_aside = Utc::now() + ChronoDuration::minutes(12);
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'unpaid' WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $2 WHERE "_id" = $1"#)
        .bind(set_aside_mp)
        .bind(second_set_aside)
        .execute(&pool)
        .await?;

    let reactivated = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "paymentProviderSubscriptionStatus": "active" }),
        &InteractionProps::root(),
    )
    .await?;
    assert_eq!(reactivated, Ok(1));

    let resumed_again: chrono::DateTime<Utc> =
        sqlx::query_scalar(r#"SELECT "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(set_aside_mp)
            .fetch_one(&pool)
            .await?;
    assert!(resumed_again <= Utc::now() + ChronoDuration::seconds(5));
    assert!(cache.get(&pending_key).await?.is_some());

    Ok(())
}

/// A caller whose `InviteProjectTeamMembers` grant is scoped to `Owned` may update `inviteeName`
/// only for memberships of teams they or their owned-grant teams own, never for other teams.
#[tokio::test]
async fn owned_inviter_cannot_rename_invitee_of_unowned_team() -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let svc = service(&pool)?;
    let pm0 = Uuid::new_v4().to_string();
    let t0 = Uuid::new_v4().to_string();
    let t1 = Uuid::new_v4().to_string();
    let t2 = Uuid::new_v4().to_string();
    let t3 = Uuid::new_v4().to_string();
    let tm_t1 = Uuid::new_v4().to_string();
    let tm_t2 = Uuid::new_v4().to_string();
    let tm_t3 = Uuid::new_v4().to_string();

    sqlx::query(
        r#"INSERT INTO "User" (_id, version, email, slug) VALUES ($1::uuid, 1, 'pm0@example.com', 'pm0')"#,
    )
    .bind(&pm0)
    .execute(&pool)
    .await?;
    for (tid, name, slug) in [
        (&t0, "Leads", "leads"),
        (&t1, "Owned By User", "owned-by-user"),
        (&t2, "Other Team", "other-team"),
        (&t3, "Owned By Team", "owned-by-team"),
    ] {
        sqlx::query(
            r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1::uuid, 1, $2::uuid, $3, $4)"#,
        )
        .bind(tid)
        .bind(PROJECT)
        .bind(name)
        .bind(slug)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamOwnerUser" (_id, version, "projectId", "ownedTeamId", "userId") VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&t1)
    .bind(&pm0)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "TeamOwnerTeam" (_id, version, "projectId", "ownedTeamId", "teamId") VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid)"#,
    )
    .bind(Uuid::new_v4())
    .bind(PROJECT)
    .bind(&t3)
    .bind(&t0)
    .execute(&pool)
    .await?;
    for (tmid, tid) in [(&tm_t1, &t1), (&tm_t2, &t2), (&tm_t3, &t3)] {
        sqlx::query(
            r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation", "inviteeName")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, $4::uuid, false, 'Original Name')"#,
        )
        .bind(tmid)
        .bind(PROJECT)
        .bind(tid)
        .bind(BO)
        .execute(&pool)
        .await?;
    }

    let mut owned_inviter = owner(&pm0);
    let mut invite_owned =
        UserPermission::allow("InviteProjectTeamMembers").with_scope(PermissionScope::Owned);
    invite_owned.team_id = Some(t0.clone());
    owned_inviter.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![invite_owned, UserPermission::allow("ReadProjectTeam")],
            is_sso_sign_in_awaited: false,
        },
    );

    // Renaming on T1 (owned by pm0) succeeds and trims/normalizes inviteeName.
    let ok_t1 = update(
        &svc,
        "TeamMember",
        &tm_t1,
        json!({ "inviteeName": "  Renamed T1  " }),
        &owned_inviter,
    )
    .await?;
    assert_eq!(ok_t1, Ok(1));
    let name_t1: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE _id = $1::uuid"#)
            .bind(&tm_t1)
            .fetch_one(&pool)
            .await?;
    assert_eq!(name_t1.as_deref(), Some("Renamed T1"));

    // Blank inviteeName clears the column to NULL on an owned team.
    let clear_t1 = update(
        &svc,
        "TeamMember",
        &tm_t1,
        json!({ "inviteeName": "   " }),
        &owned_inviter,
    )
    .await?;
    assert_eq!(clear_t1, Ok(1));
    let cleared_t1: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE _id = $1::uuid"#)
            .bind(&tm_t1)
            .fetch_one(&pool)
            .await?;
    assert_eq!(cleared_t1, None);

    // Renaming on T3 (owned by pm0's owned-grant team T0) succeeds.
    let ok_t3 = update(
        &svc,
        "TeamMember",
        &tm_t3,
        json!({ "inviteeName": "Renamed T3" }),
        &owned_inviter,
    )
    .await?;
    assert_eq!(ok_t3, Ok(1));

    // Renaming on T2 (unowned team) is refused with 422 NotAuthorized and leaves inviteeName intact.
    let denied_t2 = update(
        &svc,
        "TeamMember",
        &tm_t2,
        json!({ "inviteeName": "Hijacked Name" }),
        &owned_inviter,
    )
    .await?;
    assert_eq!(
        denied_t2,
        Err(DbError::NotAuthorized(
            "Your access lets you change the Invitee Name of some Team Members, but not of this one. You need one of these permissions for this Team Member: Project Owner, Project Admin, Invite New Members.".to_string()
        ))
    );
    let name_t2: Option<String> =
        sqlx::query_scalar(r#"SELECT "inviteeName" FROM "TeamMember" WHERE _id = $1::uuid"#)
            .bind(&tm_t2)
            .fetch_one(&pool)
            .await?;
    assert_eq!(name_t2.as_deref(), Some("Original Name"));

    // Project-wide InviteProjectTeamMembers (not Owned) can still rename T2.
    let wide_inviter = person(&pm0, &["InviteProjectTeamMembers", "ReadProjectTeam"]);
    let ok_t2_wide = update(
        &svc,
        "TeamMember",
        &tm_t2,
        json!({ "inviteeName": "Wide Renamed T2" }),
        &wide_inviter,
    )
    .await?;
    assert_eq!(ok_t2_wide, Ok(1));
    Ok(())
}

/// Concurrent invitations for the same person and team must create at most one `TeamMember` row,
/// and removing one membership row must remove any duplicate rows of that person in that team.
#[tokio::test]
async fn concurrent_team_member_invites_create_one_row_and_delete_removes_all_duplicates(
) -> TestResult {
    let Some((_db, pool)) = database().await? else {
        return Ok(());
    };
    let svc = Arc::new(service(&pool)?);
    let team_id = Uuid::new_v4().to_string();
    sqlx::query(
        r#"INSERT INTO "Team" (_id, version, "projectId", name, slug) VALUES ($1::uuid, 1, $2::uuid, 'Platform', 'platform')"#,
    )
    .bind(&team_id)
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let tm_table = ou_schema_ir::find_pg_table("TeamMember").ok_or("TeamMember table missing")?;
    let props = owner(ADA);

    // 1. 8 concurrent invites for an existing user (BO) into the same team -> exactly 1 row.
    let existing_futs = (0..8).map(|_| {
        let svc = Arc::clone(&svc);
        let team_id = team_id.clone();
        let props = props.clone();
        async move {
            let mut create_by = CreateBy::new(
                object(json!({
                    "projectId": PROJECT,
                    "teamId": team_id,
                    "userId": BO,
                })),
                props,
            );
            create_by
                .misc_data_props
                .insert("email".to_string(), json!("bo@example.com"));
            svc.create_with(tm_table, create_by).await
        }
    });
    let existing_results = futures::future::join_all(existing_futs).await;
    let existing_ok = existing_results.iter().filter(|r| r.is_ok()).count();
    let existing_dup = existing_results
        .iter()
        .filter(|r| {
            matches!(
                r,
                Err(DbError::BadData(msg)) if msg == TEAM_MEMBER_ALREADY_INVITED_MESSAGE
            )
        })
        .count();
    assert_eq!(
        existing_ok, 1,
        "expected 1 insert, got {existing_results:?}"
    );
    assert_eq!(
        existing_dup, 7,
        "expected 7 duplicate refusals, got {existing_results:?}"
    );

    let bo_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&team_id)
    .bind(BO)
    .fetch_one(&pool)
    .await?;
    assert_eq!(bo_count, 1);

    // 2. 8 concurrent invites for a brand-new email address -> exactly 1 User & 1 TeamMember.
    let new_email = "raced-new@example.com";
    let new_futs = (0..8).map(|_| {
        let svc = Arc::clone(&svc);
        let team_id = team_id.clone();
        let props = props.clone();
        async move {
            let mut create_by = CreateBy::new(
                object(json!({
                    "projectId": PROJECT,
                    "teamId": team_id,
                })),
                props,
            );
            create_by
                .misc_data_props
                .insert("email".to_string(), json!(new_email));
            svc.create_with(tm_table, create_by).await
        }
    });
    let new_results = futures::future::join_all(new_futs).await;
    let new_ok = new_results.iter().filter(|r| r.is_ok()).count();
    assert_eq!(
        new_ok, 1,
        "expected 1 new-email insert, got {new_results:?}"
    );
    let new_user_id: Uuid =
        sqlx::query_scalar(r#"SELECT _id FROM "User" WHERE email = $1 AND "deletedAt" IS NULL"#)
            .bind(new_email)
            .fetch_one(&pool)
            .await?;
    let new_tm_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2 AND "deletedAt" IS NULL"#,
    )
    .bind(&team_id)
    .bind(new_user_id)
    .fetch_one(&pool)
    .await?;
    assert_eq!(new_tm_count, 1);

    // 3. If legacy duplicate memberships already exist for (BO, team_id), deleting one row
    //    removes every membership of BO in that team.
    let legacy_dup_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "TeamMember" (_id, version, "projectId", "teamId", "userId", "hasAcceptedInvitation")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid, true)"#,
    )
    .bind(legacy_dup_id)
    .bind(PROJECT)
    .bind(&team_id)
    .bind(BO)
    .execute(&pool)
    .await?;
    let before_del: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&team_id)
    .bind(BO)
    .fetch_one(&pool)
    .await?;
    assert_eq!(before_del, 2);

    let deleted = svc
        .delete_one_by_id(tm_table, legacy_dup_id, false, &props)
        .await?;
    assert_eq!(deleted, 2);
    let after_del: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "TeamMember" WHERE "teamId" = $1::uuid AND "userId" = $2::uuid AND "deletedAt" IS NULL"#,
    )
    .bind(&team_id)
    .bind(BO)
    .fetch_one(&pool)
    .await?;
    assert_eq!(after_del, 0);

    Ok(())
}
