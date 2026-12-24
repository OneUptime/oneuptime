//! A field that has a list of choices is saved with a word of its list and no other, whoever
//! writes it, and a record that holds another word already can still be changed. Over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use async_trait::async_trait;
use ou_db_pg::{
    CreateBy, DbError, HookContext, InteractionProps, ModelHooks, OnCreate, OnUpdate,
    PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UpdateBy,
    UserPermission, UserTenantAccessPermission, UserType,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const PERSON: &str = "44444444-4444-4444-8444-444444444444";
const KEY: &str = "77777777-7777-4777-8777-777777777777";
const REFUSAL: &str =
    "\"Whenever\" is not a value of stopRemindersOnState. Use one of: Acknowledged, Resolved.";

fn rules() -> TestResult<&'static PgTableDescriptor> {
    Ok(find_pg_table("IncidentReminderRule").ok_or("no reminder rules")?)
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// A rule named `name` that stops its reminders `on` a state.
fn rule(name: &str, on: &str) -> PgRow {
    row(json!({
        "projectId": PROJECT,
        "name": name,
        "reminderIntervalInMinutes": 15,
        "stopRemindersOnState": on,
    }))
}

/// The writes of the project's owner, of an API key and of a workflow's step.
fn everybody() -> [InteractionProps; 3] {
    let person = InteractionProps::for_user(PERSON, Some(PROJECT));
    let step = InteractionProps {
        user_type: UserType::Workflow,
        ..InteractionProps::public()
    };
    [
        person,
        InteractionProps::for_api_key(PROJECT, KEY, Some("Pipeline")),
        step,
    ]
    .map(|mut props| {
        props.tenant_id = Some(PROJECT.to_string());
        props.current_plan = Some(PlanType::Enterprise);
        props.user_tenant_access_permission.insert(
            PROJECT.to_string(),
            UserTenantAccessPermission {
                permissions: vec![UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        props
    })
}

async fn service(pool: &PgPool, hooks: PgHookRegistry) -> TestResult<PgService> {
    for sql in [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{PERSON}', 1, 'owner@example.com', 'owner')"),
        format!("INSERT INTO \"ApiKey\" (_id, version, \"projectId\", name, slug, \"apiKey\", \"expiresAt\") VALUES ('{KEY}', 1, '{PROJECT}', 'Pipeline', 'pipeline', '{KEY}', now() + interval '1 day')"),
    ] {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(pool)
            .await?;
    }
    let config = PgServiceConfig {
        hooks,
        ..PgServiceConfig::default()
    };
    let executor = SqlxPgExecutor::new(pool.clone(), None);
    Ok(PgService::new(Arc::new(executor), config))
}

/// Stores a rule as an older release may have left it.
async fn store(pool: &PgPool, name: &str, on: &str) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(r#"INSERT INTO "IncidentReminderRule" ("_id", "version", "projectId", "name", "reminderIntervalInMinutes", "stopRemindersOnState") VALUES ($1, 1, $2::uuid, $3, 15, $4)"#)
        .bind(id)
        .bind(PROJECT)
        .bind(name)
        .bind(on)
        .execute(pool)
        .await?;
    Ok(id)
}

/// Each rule's name and the state that stops its reminders.
async fn stored(pool: &PgPool) -> Result<Vec<(String, String)>, sqlx::Error> {
    sqlx::query_as(
        r#"SELECT "name", "stopRemindersOnState" FROM "IncidentReminderRule" ORDER BY "name""#,
    )
    .fetch_all(pool)
    .await
}

fn pairs(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter()
        .map(|(name, on)| ((*name).to_string(), (*on).to_string()))
        .collect()
}

/// An update of every rule of the project.
fn of_all(data: Value, props: &InteractionProps) -> UpdateBy {
    let mut update = UpdateBy::new(
        row(json!({ "projectId": PROJECT })),
        row(data),
        props.clone(),
    );
    update.limit = 100;
    update
}

fn refusal(words: &str) -> Option<DbError> {
    Some(DbError::BadData(words.to_string()))
}

#[tokio::test]
async fn a_word_outside_the_list_is_saved_by_no_create_and_no_update() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool, PgHookRegistry::new()).await?;
    let rules = rules()?;
    let first = store(&pool, "First", "Resolved").await?;
    store(&pool, "Second", "Acknowledged").await?;
    let untouched = pairs(&[("First", "Resolved"), ("Second", "Acknowledged")]);

    for props in &everybody() {
        let who = props.user_type;
        let made = service.create(rules, rule("New", "Whenever"), props, vec![]);
        assert_eq!(made.await.err(), refusal(REFUSAL), "{who:?}");
        let allowed = service.check_caller_may_create(rules, rule("New", "Whenever"), props);
        assert_eq!(allowed.await.err(), refusal(REFUSAL), "{who:?}");
        let change = json!({ "name": "Changed", "stopRemindersOnState": "Whenever" });
        let one = service.update_one_by_id(rules, first, row(change.clone()), None, props);
        assert_eq!(one.await.err(), refusal(REFUSAL), "{who:?}");
        let many = service.update_by(rules, of_all(change, props));
        assert_eq!(many.await.err(), refusal(REFUSAL), "{who:?}");
        assert_eq!(stored(&pool).await?, untouched, "{who:?}");

        // A word of the list goes through, and so does no choice at all.
        let change = json!({ "stopRemindersOnState": "Resolved", "reminderTarget": null });
        let changed = service.update_by(rules, of_all(change, props)).await?;
        assert_eq!(changed, 2, "{who:?}");
        let change = json!({ "stopRemindersOnState": "Acknowledged", "reminderTarget": "" });
        let query = row(json!({ "name": "Second" }));
        let change = UpdateBy::new(query, row(change), props.clone());
        assert_eq!(service.update_by(rules, change).await?, 1, "{who:?}");
        assert_eq!(stored(&pool).await?, untouched, "{who:?}");
    }

    // Who may not write a rule at all is told that first.
    let [person, ..] = everybody();
    let mut reader = person.clone();
    if let Some(access) = reader.user_tenant_access_permission.get_mut(PROJECT) {
        access.permissions = vec![UserPermission::allow("ReadIncidentReminderRule")];
    }
    let made = service.create(rules, rule("New", "Whenever"), &reader, vec![]);
    let refused = made.await.err().ok_or("a reader made a rule")?;
    assert_ne!(Some(refused), refusal(REFUSAL));

    // OneUptime itself is held to no list.
    let root = InteractionProps::root();
    service
        .create(rules, rule("Third", "Whenever"), &root, vec![])
        .await?;
    let change = json!({ "stopRemindersOnState": "Whenever" });
    assert_eq!(service.update_by(rules, of_all(change, &root)).await?, 3);
    Ok(())
}

#[tokio::test]
async fn a_word_a_record_holds_already_may_stay() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let service = service(&pool, PgHookRegistry::new()).await?;
    let rules = rules()?;
    let first = store(&pool, "A", "Whenever").await?;
    store(&pool, "B", "Whenever").await?;
    let [person, ..] = everybody();

    // Every field sent back, one of them changed: of one record, and of all that hold the word.
    let change = row(json!({ "name": "A2", "stopRemindersOnState": "Whenever" }));
    let changed = service.update_one_by_id(rules, first, change, None, &person);
    assert_eq!(changed.await?, 1);
    let same = json!({ "reminderIntervalInMinutes": 30, "stopRemindersOnState": "Whenever" });
    assert_eq!(
        service
            .update_by(rules, of_all(same.clone(), &person))
            .await?,
        2
    );

    // Another such word is a new one, and so is this one for a record that holds a listed word.
    let change = row(json!({ "stopRemindersOnState": "Never" }));
    let changed = service.update_one_by_id(rules, first, change, None, &person);
    let never =
        "\"Never\" is not a value of stopRemindersOnState. Use one of: Acknowledged, Resolved.";
    assert_eq!(changed.await.err(), refusal(never));
    store(&pool, "C", "Resolved").await?;
    let changed = service.update_by(rules, of_all(same, &person)).await;
    assert_eq!(changed.err(), refusal(REFUSAL));
    let kept = pairs(&[("A2", "Whenever"), ("B", "Whenever"), ("C", "Resolved")]);
    assert_eq!(stored(&pool).await?, kept);
    Ok(())
}

/// The hooks of a table that checks one word itself, once a write is permitted, writes another
/// the way the list has it, and gives a rule made without a state one of its own.
struct OwnChecks;

const OWN_WORDS: &str = "Reminders always stop once an incident is resolved.";

impl OwnChecks {
    fn tidy(data: &mut PgRow) {
        if data.get("reminderTarget") == Some(&json!("owners only")) {
            data.insert("reminderTarget".to_string(), json!("OwnersOnly"));
        }
    }

    fn check(data: &PgRow) -> Result<(), DbError> {
        if data.get("stopRemindersOnState") == Some(&json!("Never")) {
            return Err(DbError::BadData(OWN_WORDS.to_string()));
        }
        Ok(())
    }
}

#[async_trait]
impl ModelHooks for OwnChecks {
    async fn on_before_create(
        &self,
        _ctx: HookContext<'_>,
        mut create_by: CreateBy,
    ) -> Result<OnCreate, DbError> {
        Self::tidy(&mut create_by.data);
        create_by
            .data
            .entry("stopRemindersOnState")
            .or_insert_with(|| json!("Set By OneUptime"));
        Ok(OnCreate::new(create_by))
    }

    async fn on_create_permitted(
        &self,
        _ctx: HookContext<'_>,
        on_create: &mut OnCreate,
    ) -> Result<(), DbError> {
        Self::check(&on_create.create_by.data)
    }

    async fn on_before_update(
        &self,
        _ctx: HookContext<'_>,
        mut update_by: UpdateBy,
    ) -> Result<OnUpdate, DbError> {
        Self::tidy(&mut update_by.data);
        Ok(OnUpdate::new(update_by))
    }

    async fn on_update_permitted(
        &self,
        _ctx: HookContext<'_>,
        update_by: &mut UpdateBy,
    ) -> Result<(), DbError> {
        Self::check(&update_by.data)
    }
}

#[tokio::test]
async fn a_tables_own_hooks_have_their_say_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let mut hooks = PgHookRegistry::new();
    hooks.register("IncidentReminderRule", Arc::new(OwnChecks))?;
    let service = service(&pool, hooks).await?;
    let rules = rules()?;
    let [person, ..] = everybody();

    let made = service.create(rules, rule("New", "Never"), &person, vec![]);
    assert_eq!(made.await.err(), refusal(OWN_WORDS));
    let made = service.create(rules, rule("New", "Whenever"), &person, vec![]);
    assert_eq!(made.await.err(), refusal(REFUSAL));

    let mut tidied = rule("New", "Resolved");
    tidied.insert("reminderTarget".to_string(), json!("owners only"));
    let made = service.create(rules, tidied, &person, vec![]).await?.record;
    assert_eq!(made["reminderTarget"], "OwnersOnly");
    let mut without = rule("Without", "");
    without.remove("stopRemindersOnState");
    let of_hook = service.create(rules, without, &person, vec![]).await?;
    assert_eq!(of_hook.record["stopRemindersOnState"], "Set By OneUptime");

    let id = Uuid::parse_str(made["_id"].as_str().ok_or("no id")?)?;
    for (change, refused) in [
        (
            json!({ "stopRemindersOnState": "Never" }),
            refusal(OWN_WORDS),
        ),
        (
            json!({ "stopRemindersOnState": "Whenever" }),
            refusal(REFUSAL),
        ),
        (json!({ "reminderTarget": "owners only" }), None),
    ] {
        let changed = service.update_one_by_id(rules, id, row(change.clone()), None, &person);
        assert_eq!(changed.await.err(), refused, "{change}");
    }
    Ok(())
}
