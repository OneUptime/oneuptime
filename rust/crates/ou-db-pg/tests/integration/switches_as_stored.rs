//! A switch reaches the hooks and the checks of a write as the boolean PostgreSQL stores, however
//! it was sent, and a value no switch stores is refused before any of them (Node's
//! `coerceBooleanColumns` and `refuseUnstorableBooleanValues`), over a real PostgreSQL holding the
//! Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, FindBy, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const REFUSAL: &str = "isEnabled must be true or false.";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn member_with(permission: &str) -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow(permission)],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// A workflow's hooks, which keep the switch of every write they are asked about. The workflow
/// named "Text" gets its switch from them, as text.
#[derive(Default)]
struct SeenSwitches(Mutex<Vec<(&'static str, Value)>>);

impl SeenSwitches {
    fn see(&self, step: &'static str, data: &PgRow) {
        let switch = data.get("isEnabled").cloned().unwrap_or(Value::Null);
        self.0.lock().push((step, switch));
    }

    fn take(&self) -> Vec<(&'static str, Value)> {
        std::mem::take(&mut *self.0.lock())
    }

    fn write_text(data: &mut PgRow) {
        if data.get("name") == Some(&json!("Text")) {
            data.insert("isEnabled".to_string(), json!("yes"));
        }
    }
}

#[async_trait]
impl ModelHooks for SeenSwitches {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        self.see("before create", &create_by.data);
        Self::write_text(&mut create_by.data);
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        self.see("create permitted", &on_create.create_by.data);
        Ok(())
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.see("before update", &update_by.data);
        Self::write_text(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        self.see("update permitted", &update_by.data);
        Ok(())
    }
}

/// The spellings PostgreSQL reads as a switch that is on, and as one that is off.
fn spellings() -> Vec<(Value, bool)> {
    let on = [json!(true), json!("true"), json!("1"), json!("yes")];
    let more = [json!(1), json!(" ON "), json!("t")];
    let off = [json!(false), json!("false"), json!("0"), json!("No")];
    let on = on.into_iter().chain(more).map(|value| (value, true));
    let off = off.into_iter().chain([json!(0), json!("off")]);
    on.chain(off.map(|value| (value, false))).collect()
}

/// Values no switch stores: a word that is none, a number that is none, and a value in a wrapper,
/// which the statement would have been handed the text of.
fn not_switches() -> [Value; 5] {
    [
        json!("maybe"),
        json!(""),
        json!(2),
        json!([true]),
        json!({"_type": "Name", "value": "true"}),
    ]
}

async fn seed(pool: &PgPool) -> TestResult {
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    Ok(())
}

/// Each workflow's name and whether it is on.
async fn switches(pool: &PgPool) -> Result<Vec<(String, Option<bool>)>, sqlx::Error> {
    sqlx::query_as(r#"SELECT "name", "isEnabled" FROM "Workflow" ORDER BY "name""#)
        .fetch_all(pool)
        .await
}

/// The service with the hooks, and one without any.
fn services(pool: &PgPool, seen: &Arc<SeenSwitches>) -> TestResult<[PgService; 2]> {
    let mut hooks = PgHookRegistry::new();
    hooks.register("Workflow", seen.clone())?;
    let service = |hooks: PgHookRegistry| {
        let config = PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        };
        PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config)
    };
    Ok([service(hooks), service(PgHookRegistry::new())])
}

/// A workflow of the project that is off.
async fn workflow(pool: &PgPool, name: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "Workflow" ("_id", "version", "projectId", "name", "slug", "isEnabled") VALUES ($1, 1, $2::uuid, $3, $3, false)"#)
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .execute(pool)
        .await?;
    Ok(id)
}

#[tokio::test]
async fn a_switch_reaches_the_hooks_as_it_is_stored() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let seen = Arc::new(SeenSwitches::default());
    let [service, _] = services(&pool, &seen)?;
    let workflows = table("Workflow")?;
    let owner = member_with("ProjectOwner");

    for (index, (sent, stored)) in spellings().into_iter().enumerate() {
        let name = format!("Workflow {index}");
        let made = row(json!({ "name": name, "isEnabled": sent }));
        let created = service
            .create(workflows, made, &owner, vec![])
            .await?
            .record;
        let switch = json!(stored);
        let asked = [
            ("before create", switch.clone()),
            ("create permitted", switch.clone()),
        ];
        assert_eq!(seen.take(), asked, "{sent}");
        assert_eq!(created["isEnabled"], switch, "{sent}");

        // Its row holds the other value before the update.
        let id = Uuid::parse_str(created["_id"].as_str().ok_or("no id")?)?;
        sqlx::query(r#"UPDATE "Workflow" SET "isEnabled" = $2 WHERE "_id" = $1"#)
            .bind(id)
            .bind(!stored)
            .execute(&pool)
            .await?;
        let change = row(json!({ "isEnabled": sent }));
        let changed = service.update_one_by_id(workflows, id, change, None, &owner);
        assert_eq!(changed.await?, 1, "{sent}");
        let asked = [
            ("before update", switch.clone()),
            ("update permitted", switch),
        ];
        assert_eq!(seen.take(), asked, "{sent}");
        assert!(
            switches(&pool).await?.contains(&(name, Some(stored))),
            "{sent}"
        );
    }

    // Several rows of one update, and what a query that asks for the switch finds.
    let mut everyone = UpdateBy::new(
        row(json!({ "projectId": PROJECT })),
        row(json!({ "isEnabled": "on" })),
        owner.clone(),
    );
    everyone.limit = 100;
    let all = spellings().len();
    assert_eq!(service.update_by(workflows, everyone).await?, all as u64);
    assert_eq!(seen.take()[0], ("before update", json!(true)));
    let asking = |switch: Value| {
        let query = row(json!({ "projectId": PROJECT, "isEnabled": switch }));
        let mut find = FindBy::new(query, owner.clone());
        find.limit = 100;
        service.find_with(workflows, find)
    };
    for (asked, found) in [(json!("ON"), all), (json!("t"), all), (json!("off"), 0)] {
        assert_eq!(asking(asked.clone()).await?.rows.len(), found, "{asked}");
    }
    assert_eq!(
        asking(json!("maybe")).await.err(),
        Some(DbError::BadData(REFUSAL.to_string()))
    );

    // What a hook writes is made one too, before what comes after it.
    let made = row(json!({ "name": "Text" }));
    let created = service
        .create(workflows, made, &owner, vec![])
        .await?
        .record;
    let asked = [
        ("before create", Value::Null),
        ("create permitted", json!(true)),
    ];
    assert_eq!(seen.take(), asked);
    assert_eq!(created["isEnabled"], json!(true));
    let id = Uuid::parse_str(created["_id"].as_str().ok_or("no id")?)?;
    let change = row(json!({ "name": "Text", "isEnabled": false }));
    service
        .update_one_by_id(workflows, id, change, None, &owner)
        .await?;
    let asked = [
        ("before update", json!(false)),
        ("update permitted", json!(true)),
    ];
    assert_eq!(seen.take(), asked);
    Ok(())
}

#[tokio::test]
async fn what_is_no_switch_is_refused_before_the_hooks() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let seen = Arc::new(SeenSwitches::default());
    let workflows = table("Workflow")?;
    let owner = member_with("ProjectOwner");
    let root = InteractionProps::root();
    let refusal = Some(DbError::BadData(REFUSAL.to_string()));
    let id = workflow(&pool, "Page").await?;

    // With hooks and without, for a person and for OneUptime itself.
    for service in &services(&pool, &seen)? {
        for props in [&owner, &root] {
            for sent in not_switches() {
                let made = row(json!({ "projectId": PROJECT, "name": "New", "isEnabled": sent }));
                let created = service.create(workflows, made.clone(), props, vec![]);
                assert_eq!(created.await.err(), refusal, "{sent}");
                let allowed = service.check_caller_may_create(workflows, made, props);
                assert_eq!(allowed.await.err(), refusal, "{sent}");
                let change = row(json!({ "isEnabled": sent }));
                let changed = service.update_one_by_id(workflows, id, change, None, props);
                assert_eq!(changed.await.err(), refusal, "{sent}");
            }
        }
        // Who may not change a workflow is told that first.
        let reader = member_with("ReadWorkflow");
        let change = row(json!({ "isEnabled": "maybe" }));
        let refused = service.update_one_by_id(workflows, id, change, None, &reader);
        let refused = refused.await.err().ok_or("a reader changed a workflow")?;
        assert_ne!(Some(refused), refusal);
        assert!(seen.take().is_empty());
        assert_eq!(switches(&pool).await?, [("Page".to_string(), Some(false))]);
        // An empty switch is no wrong one.
        let empty = row(json!({ "projectId": PROJECT, "name": "New", "isEnabled": null }));
        service
            .check_caller_may_create(workflows, empty, &owner)
            .await?;
    }
    Ok(())
}

/// A record brought back with "false" is not stamped as archived just now, by whoever did it.
#[tokio::test]
async fn a_switch_turned_off_with_a_word_takes_its_stamps_away() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed(&pool).await?;
    let [_, service] = services(&pool, &Arc::new(SeenSwitches::default()))?;
    let id = workflow(&pool, "Page").await?;
    for (sent, archived) in [("yes", true), ("false", false)] {
        let change = row(json!({ "isArchived": sent }));
        let owner = member_with("ProjectOwner");
        let changed = service.update_one_by_id(table("Workflow")?, id, change, None, &owner);
        assert_eq!(changed.await?, 1);
        let stamps: (bool, bool, bool) = sqlx::query_as(
            r#"SELECT "isArchived", "archivedAt" IS NOT NULL, "archivedByUserId" IS NOT NULL FROM "Workflow" WHERE "_id" = $1"#,
        )
        .bind(id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(stamps, (archived, archived, archived), "{sent}");
    }
    Ok(())
}
