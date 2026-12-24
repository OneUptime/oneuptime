//! Lists an update changes by their entries (`addToList`, `removeFromList`), over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): a table's hooks are handed each list whole, as the change
//! leaves it, and the row's write touches only the entries the change names (#17647).

use async_trait::async_trait;
use ou_db_pg::{
    DbError, HookContext, InteractionProps, ListChange, ListChanges, ModelHooks, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use ou_testkit::TestPgDatabase;
use parking_lot::Mutex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OTHER_PROJECT: &str = "12121212-1212-4212-8212-121212121212";
const OWNER: &str = "44444444-4444-4444-8444-444444444444";
const BLUE: &str = "22222222-2222-4222-8222-222222222222";
const RED: &str = "33333333-3333-4333-8333-333333333333";
const GREEN: &str = "55555555-5555-4555-8555-555555555555";
/// The other project's label.
const TEAL: &str = "66666666-6666-4666-8666-666666666666";
const LABELS: [(&str, &str, &str); 4] = [
    (BLUE, "blue", PROJECT),
    (RED, "red", PROJECT),
    (GREEN, "green", PROJECT),
    (TEAL, "teal", OTHER_PROJECT),
];

/// What a service's hook does before the row is written.
#[derive(Default)]
enum Does {
    #[default]
    Nothing,
    /// Somebody else changes the links in the database.
    Meanwhile(String),
    /// Writes a list of its own over the one it is handed.
    Sends(Value),
    /// Takes the list out of the update.
    TakesOut,
}

/// A service's hook, which keeps the labels it is handed before and after the write.
struct ServiceHooks {
    pool: PgPool,
    does: Mutex<Does>,
    handed: Mutex<Vec<Vec<&'static str>>>,
}

impl ServiceHooks {
    fn keep(&self, update_by: &UpdateBy) {
        let labels = update_by.data.get("labels").and_then(Value::as_array);
        let ids = labels
            .into_iter()
            .flatten()
            .filter_map(|l| l["_id"].as_str());
        let mut handed = names(ids);
        if update_by.list_changes.is_some() {
            handed.push("and entries beside them");
        }
        self.handed.lock().push(handed);
    }
}

#[async_trait]
impl ModelHooks for ServiceHooks {
    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        self.keep(&update_by);
        let does = std::mem::take(&mut *self.does.lock());
        match does {
            Does::Nothing => {}
            Does::Meanwhile(sql) => {
                let written = sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&self.pool);
                written
                    .await
                    .map_err(|error| DbError::Database(error.to_string()))?;
            }
            Does::Sends(labels) => {
                update_by.data.insert("labels".to_string(), labels);
            }
            Does::TakesOut => {
                update_by.data.remove("labels");
            }
        }
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_success(
        &self,
        _ctx: HookContext<'_>,
        on_update: &mut OnUpdate,
        _updated_ids: &[Uuid],
    ) -> Result<(), DbError> {
        self.keep(&on_update.update_by);
        Ok(())
    }
}

/// The names of the labels `ids`, in the order `LABELS` has them.
fn names<'a>(ids: impl Iterator<Item = &'a str>) -> Vec<&'static str> {
    let ids: Vec<&str> = ids.collect();
    let named = LABELS.iter().filter(|(id, _, _)| ids.contains(id));
    named.map(|(_, name, _)| *name).collect()
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn services() -> TestResult<&'static PgTableDescriptor> {
    find_pg_table("Service").ok_or_else(|| "no table Service".into())
}

/// A user of the project holding `ProjectOwner`.
fn owner() -> InteractionProps {
    let mut props = InteractionProps::for_user(OWNER, Some(PROJECT));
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

fn entries(add: &[&str], remove: &[&str]) -> TestResult<ListChanges> {
    let ids = |ids: &[&str]| {
        let ids = ids.iter().map(|id| Uuid::parse_str(id));
        ids.collect::<Result<Vec<Uuid>, _>>()
    };
    let change = ListChange {
        add: ids(add)?,
        remove: ids(remove)?,
    };
    Ok(ListChanges::from([("labels".to_string(), change)]))
}

/// Two projects, their labels, and a service of the first one labelled blue.
struct World {
    _db: TestPgDatabase,
    pool: PgPool,
    hooks: Arc<ServiceHooks>,
    service: PgService,
    record: Uuid,
}

impl World {
    async fn new() -> TestResult<Option<Self>> {
        let Some((db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(None);
        };
        let mut statements = vec![format!(
            "INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"
        )];
        for project in [PROJECT, OTHER_PROJECT] {
            statements.push(format!(
                "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{project}', 1, '{project}', '{project}')"
            ));
        }
        for (id, name, project) in LABELS {
            statements.push(format!(
                "INSERT INTO \"Label\" (_id, version, \"projectId\", name, slug, color) VALUES ('{id}', 1, '{project}', '{name}', '{name}', '#000000')"
            ));
        }
        for sql in statements {
            sqlx::query(sqlx::AssertSqlSafe(sql)).execute(&pool).await?;
        }
        let hooks = Arc::new(ServiceHooks {
            pool: pool.clone(),
            does: Mutex::default(),
            handed: Mutex::default(),
        });
        let mut registry = PgHookRegistry::new();
        registry.register("Service", hooks.clone())?;
        let config = PgServiceConfig {
            hooks: registry,
            ..PgServiceConfig::default()
        };
        let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
        let mut world = Self {
            _db: db,
            pool,
            hooks,
            service: PgService::new(executor, config),
            record: Uuid::nil(),
        };
        world.record = world.labelled("Checkout", PROJECT, BLUE).await?;
        Ok(Some(world))
    }

    /// A service of `project` carrying `label`: its id.
    async fn labelled(&self, name: &str, project: &str, label: &str) -> TestResult<Uuid> {
        let data = row(json!({ "projectId": project, "name": name, "labels": [label] }));
        let root = InteractionProps::root();
        let created = self.service.create(services()?, data, &root, vec![]);
        let record = created.await?.record;
        let id = record.get("_id").and_then(Value::as_str).ok_or("no _id")?;
        Ok(Uuid::parse_str(id)?)
    }

    /// A change of the service's labels by the project's owner, as the hook does what it is told:
    /// how many services it wrote.
    async fn change(&self, does: Does, add: &[&str], remove: &[&str]) -> TestResult<u64> {
        *self.hooks.does.lock() = does;
        let changes = Some(entries(add, remove)?);
        let owner = owner();
        let changed = self
            .service
            .update_one_by_id(services()?, self.record, Map::new(), changes, &owner)
            .await?;
        Ok(changed)
    }

    /// The labels the hook was handed since the last time, before and after each write.
    fn handed(&self) -> Vec<Vec<&'static str>> {
        std::mem::take(&mut *self.hooks.handed.lock())
    }

    /// The labels `service` carries, as the database holds them.
    async fn labels_of(&self, service: Uuid) -> TestResult<Vec<&'static str>> {
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT \"labelId\"::text FROM \"ServiceLabel\" WHERE \"serviceId\" = $1",
        )
        .bind(service)
        .fetch_all(&self.pool)
        .await?;
        Ok(names(ids.iter().map(String::as_str)))
    }
}

#[tokio::test]
async fn hooks_are_handed_the_whole_list_and_only_the_named_entries_are_written() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let service = world.record;
    // As the change leaves the list, before the write and after it.
    assert_eq!(world.change(Does::Nothing, &[RED], &[]).await?, 1);
    assert_eq!(world.handed(), [["blue", "red"], ["blue", "red"]]);
    assert_eq!(world.labels_of(service).await?, ["blue", "red"]);

    // A label somebody else adds at the same moment stays.
    let added = Does::Meanwhile(format!(
        "INSERT INTO \"ServiceLabel\" (\"serviceId\", \"labelId\") VALUES ('{service}', '{GREEN}')"
    ));
    assert_eq!(world.change(added, &[], &[BLUE]).await?, 1);
    assert_eq!(world.handed(), [["red"], ["red"]]);
    assert_eq!(world.labels_of(service).await?, ["red", "green"]);
    // One they take off is not put back.
    let taken_off = Does::Meanwhile(format!(
        "DELETE FROM \"ServiceLabel\" WHERE \"serviceId\" = '{service}' AND \"labelId\" = '{RED}'"
    ));
    assert_eq!(world.change(taken_off, &[BLUE], &[]).await?, 1);
    assert_eq!(world.handed(), [["blue", "red", "green"]; 2]);
    assert_eq!(world.labels_of(service).await?, ["blue", "green"]);

    // Adding a label it carries and taking off one it does not changes nothing.
    assert_eq!(world.change(Does::Nothing, &[GREEN], &[RED]).await?, 1);
    assert_eq!(world.handed(), [["blue", "green"], ["blue", "green"]]);
    assert_eq!(world.labels_of(service).await?, ["blue", "green"]);

    // A hook's own list is saved as the hook leaves it: whole, or not at all.
    let sent = Does::Sends(json!([{ "_id": GREEN }]));
    assert_eq!(world.change(sent, &[RED], &[]).await?, 1);
    assert_eq!(
        world.handed(),
        [vec!["blue", "red", "green"], vec!["green"]]
    );
    assert_eq!(world.labels_of(service).await?, ["green"]);
    assert_eq!(world.change(Does::TakesOut, &[RED], &[]).await?, 1);
    assert_eq!(world.handed(), [vec!["red", "green"], vec![]]);
    assert_eq!(world.labels_of(service).await?, ["green"]);
    Ok(())
}

#[tokio::test]
async fn entries_change_on_one_record_that_the_caller_may_change() -> TestResult {
    let world = ou_testkit::or_skip!(World::new().await?);
    let refused = |data: Value, query: Option<Value>| {
        let world = &world;
        async move {
            let data = row(data);
            let mut update_by = match query {
                Some(query) => UpdateBy::new(row(query), data, owner()),
                None => UpdateBy::by_id(world.record, data, owner()),
            };
            update_by.list_changes = Some(entries(&[RED], &[])?);
            let answer = world.service.update_by(services()?, update_by).await;
            Ok::<_, Box<dyn std::error::Error>>(answer.err())
        }
    };
    let twice = refused(json!({ "labels": [GREEN] }), None).await?;
    assert_eq!(
        twice,
        Some(DbError::BadData(
            "labels is both in data and in addToList or removeFromList. Send the whole list in data, or the entries to add and take off in addToList and removeFromList."
                .to_string()
        ))
    );
    let search = world.labelled("Search", PROJECT, GREEN).await?;
    let several = refused(json!({}), Some(json!({ "projectId": PROJECT }))).await?;
    assert_eq!(
        several,
        Some(DbError::BadData(
            "Entries are added to the lists of one record at a time, and taken off them. Name the record by its ID."
                .to_string()
        ))
    );
    // A query that names one record is as good as its id.
    let one = refused(json!({}), Some(json!({ "name": "Search" }))).await?;
    assert_eq!(one, None);
    assert_eq!(world.handed(), [["red", "green"], ["red", "green"]]);
    assert_eq!(world.labels_of(search).await?, ["red", "green"]);

    // Another project's service: no list is read, no hook runs, nothing is written.
    let theirs = world.labelled("Ledger", OTHER_PROJECT, TEAL).await?;
    let changes = Some(entries(&[RED], &[TEAL])?);
    let owner = owner();
    let changed = world
        .service
        .update_one_by_id(services()?, theirs, Map::new(), changes, &owner)
        .await?;
    assert_eq!(changed, 0);
    assert!(world.handed().is_empty());
    assert_eq!(world.labels_of(theirs).await?, ["teal"]);
    assert_eq!(world.labels_of(world.record).await?, ["blue"]);
    Ok(())
}
