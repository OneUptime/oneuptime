//! The hooks this crate registers (`ou_domain_core::hooks`), run by a
//! `PgService` over a database copied from Node's baseline, as the server
//! runs them: the files, projects and saved views a caller is handed are
//! the ones Node's services hand them, and what a caller may not write of
//! files and saved views is refused as Node's services refuse it.

use chrono::{Duration as ChronoDuration, Utc};
use ou_billing::{
    BillingError, BillingProvider, BillingSettings, BillingSubscription, Invoice, InvoiceCharge,
    InvoicePaymentResult, MeteredPlanPrice, MeteredSubscription, MeteredUsageWriteOptions,
    NewCustomer, PaymentMethod, PlanSubscription, ProductType, SubscribeToMeteredPlan,
    SubscribeToPlan, SubscriptionItemSpec, SubscriptionPlans, SubscriptionStatus,
    SubscriptionStatusPage, Trial,
};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    AccessChange, AccessChangeAnnouncer, AccessChangeRelay, DbError, HookRegistryError,
    InteractionProps, PermissionRefreshRelay, PgHookRegistry, PgRow, PgService, PgServiceConfig,
    PlanType, SqlxPgExecutor, UserGlobalAccessPermission, UserPermission,
    UserTenantAccessPermission,
};
use ou_domain_core::billing_projects::DIRECT_PLAN_UPDATE_REFUSED_MESSAGE;
use ou_domain_core::hooks::{
    register_model_hooks, register_model_hooks_with_billing, register_model_hooks_with_relays,
    ProjectBillingConfig, ProjectHooks, FILE_DELETE_REFUSED_MESSAGE, FILE_UPDATE_REFUSED_MESSAGE,
    NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE, REQUIRED_PROVIDER_CANNOT_SIGN_IN_MESSAGE,
    VIEW_DELETE_REFUSED_MESSAGE, VIEW_EDIT_REFUSED_MESSAGE, VIEW_SHARE_REFUSED_MESSAGE,
};
use ou_domain_core::monitors_probes::{
    MONITOR_STATUS_OLDEST_WITHIN_90_DAYS_DELETE_MESSAGE, MONITOR_STATUS_ONLY_EVENT_DELETE_MESSAGE,
};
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
            "File",
            "MonitorStatusTimeline",
            "MonitorTemplate",
            "Project",
            "TableView",
            "TeamMember",
            "TeamPermission",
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

    let rows = views(None, owner(ADA)).await?;
    assert_eq!(names(&rows), ["a mine", "c shared"]);
    assert!(has(&rows, "createdByUserId") && has(&rows, "facets"));

    let every_view = ["a mine", "b theirs", "c shared", "d said to be shared"];
    let select = json!({ "_id": true, "name": true });
    for props in [master_admin(), api_key(), InteractionProps::root()] {
        let rows = views(Some(select.clone()), props).await?;
        assert_eq!(names(&rows), every_view);
    }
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

#[derive(Debug, Default)]
struct RecordingRechargeBilling {
    charges: Mutex<Vec<(String, String, f64)>>,
}

#[async_trait::async_trait]
impl BillingProvider for RecordingRechargeBilling {
    async fn create_customer(&self, _: NewCustomer<'_>) -> Result<String, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_plan(
        &self,
        _: SubscribeToPlan<'_>,
    ) -> Result<PlanSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn subscribe_to_metered_plan(
        &self,
        _: SubscribeToMeteredPlan<'_>,
    ) -> Result<MeteredSubscription, BillingError> {
        Err(BillingError::NotEnabled)
    }
    async fn is_promo_code_valid(&self, _: &str) -> Result<bool, BillingError> {
        Err(BillingError::NotEnabled)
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
    async fn cancel_subscription(&self, _: &str) -> Result<(), BillingError> {
        Err(BillingError::NotEnabled)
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
        charge: InvoiceCharge<'_>,
    ) -> Result<(), BillingError> {
        self.charges.lock().push((
            charge.customer_id.to_string(),
            charge.item_text.to_string(),
            charge.amount_in_usd,
        ));
        Ok(())
    }
}

/// Enabling SMS/Call or AI Auto Recharge through `PgService` immediately charges
/// via `BillingProvider` when the project balance is below threshold, and direct
/// `paymentProviderPlanId` updates are refused when billing is enabled (#14264).
#[tokio::test]
async fn project_hooks_block_direct_plan_edits_and_auto_recharge_low_balances() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(database().await?);
    sqlx::query(
        r#"UPDATE "Project"
           SET "paymentProviderCustomerId" = 'cus_hook_1',
               "smsOrCallCurrentBalanceInUSDCents" = 500,
               "aiCurrentBalanceInUSDCents" = 200
           WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;

    let billing = Arc::new(RecordingRechargeBilling::default());
    let cache = Arc::new(LocalCacheBackend::new(128));
    let mut registry = PgHookRegistry::new();
    registry.register(
        "Project",
        Arc::new(ProjectHooks::with_billing(
            true,
            Some(Arc::clone(&billing) as Arc<dyn BillingProvider>),
            Some(cache),
        )),
    )?;
    let svc = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        },
    );

    // Direct paymentProviderPlanId update by non-root is refused.
    let err = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "paymentProviderPlanId": "price_ent_m" }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(
        err,
        Err(DbError::BadData(
            DIRECT_PLAN_UPDATE_REFUSED_MESSAGE.to_string()
        ))
    );

    // Enabling both SMS/Call and AI auto-recharge triggers immediate charges for low balances.
    let updated = update(
        &svc,
        "Project",
        PROJECT,
        json!({
            "enableAutoRechargeSmsOrCallBalance": true,
            "autoRechargeSmsOrCallByBalanceInUSD": 25,
            "autoRechargeSmsOrCallWhenCurrentBalanceFallsInUSD": 10,
            "enableAutoRechargeAiBalance": true,
            "autoAiRechargeByBalanceInUSD": 30,
            "autoRechargeAiWhenCurrentBalanceFallsInUSD": 10,
        }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(updated, Ok(1));

    let charges = billing.charges.lock().clone();
    assert_eq!(
        charges,
        vec![
            (
                "cus_hook_1".to_string(),
                "SMS & Call Balance Auto-Recharge".to_string(),
                25.0
            ),
            (
                "cus_hook_1".to_string(),
                "AI Balance Auto-Recharge".to_string(),
                30.0
            ),
        ]
    );
    let (sms_bal, ai_bal): (i32, i32) = sqlx::query_as(
        r#"SELECT "smsOrCallCurrentBalanceInUSDCents", "aiCurrentBalanceInUSDCents"
           FROM "Project" WHERE "_id" = $1::uuid"#,
    )
    .bind(PROJECT)
    .fetch_one(&pool)
    .await?;
    assert_eq!(sms_bal, 3_000);
    assert_eq!(ai_bal, 3_200);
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

    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks)?;
    let mut cfg = PgServiceConfig {
        hooks,
        ..Default::default()
    };
    cfg.rbac.is_billing_enabled = true;
    let svc = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), cfg);
    let tm_table = ou_db_pg::metadata::find_table("TeamMember").ok_or("TeamMember table")?;

    // 1. First member created accepted -> allowed on Free plan AND seeds all 55 default notification settings!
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
    assert_eq!(seeded_count, 55);

    // 2. Adding user_1 to a second team on the Free plan succeeds (already counted!) and stays idempotent at 55.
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
    assert_eq!(seeded_after, 55);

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
    //    and accepting the pending invite seeds all 55 default settings for user_2!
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
    assert_eq!(after_accept, 55);
    Ok(())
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

/// `ProjectHooks` refuses turning on `requireSsoForLogin` (or pinning a provider)
/// when no enabled SSO provider can sign people in to the project, accepts it once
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
    let create_err = svc
        .create(
            project_table,
            json!({ "name": "Locked Out", "requireSsoForLogin": true })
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
        ))
    );

    // 2. Updating Project.requireSsoForLogin = true without any provider is refused.
    let no_provider = update(
        &svc,
        "Project",
        PROJECT,
        json!({ "requireSsoForLogin": true }),
        &owner(ADA),
    )
    .await?;
    assert_eq!(
        no_provider,
        Err(DbError::BadData(
            NO_SSO_PROVIDER_TO_REQUIRE_MESSAGE.to_string()
        ))
    );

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

    // 6. Restricted GlobalSSO does not reach the project until an enabled GlobalSSOProject attaches it.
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
                    "doNotSyncFields": ["monitorDestination", "requestHeaders"]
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
                    "doNotSyncFields": ["databaseMonitor.connection"]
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
/// customer & flat-fee/metered subscriptions in `on_create_success`, persists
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
