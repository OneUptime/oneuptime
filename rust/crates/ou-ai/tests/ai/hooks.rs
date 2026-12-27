//! The AI models' hooks, run by the PostgreSQL service where Node's services run them.

use std::sync::Arc;

use ou_ai::daily_limits::{
    apply_ai_daily_limit_rules, coerce_numeric_column_value,
    MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD, MAX_PROJECT_AI_DAILY_TOKEN_LIMIT, SPEND_LIMIT_ERROR,
    SPEND_LIMIT_NOT_BILLED_ERROR, TOKEN_LIMIT_ERROR,
};
use ou_ai::hooks::{
    register_model_hooks, LlmProviderHooks, PersonalRecordHooks, ProjectAiDailyLimitsHooks,
    AI_CONVERSATIONS_ARE_PERSONAL_MESSAGE, BASE_URL_REFUSAL,
};
use ou_ai::store::memory::{InMemoryProject, InMemoryRun};
use ou_config::setup::GLOBAL_LLM_PROVIDER_ID;
use ou_db_pg::server_products::ServerProductsSource;
use ou_db_pg::{
    CreateBy, DbError, DeleteBy, FindBy, HookContext, HookRegistryError, InteractionProps,
    ModelHooks, PgHookRegistry, PgService, UpdateBy, UserPermission, UserTenantAccessPermission,
};
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use uuid::Uuid;

use crate::common::{
    provider, Backing, Stores, TestResult, OTHER_PROJECT, OTHER_USER, PROJECT, USER,
};

/// A JSON object from `value`.
pub(crate) fn object(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

/// A registry holding this crate's hooks.
pub(crate) fn registry() -> Result<PgHookRegistry, HookRegistryError> {
    let mut registry = PgHookRegistry::new();
    register_model_hooks(&mut registry, &ServerProductsSource::default())?;
    Ok(registry)
}

/// The table named `name`.
pub(crate) fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    ou_db_pg::metadata::find_table(name).ok_or(format!("no table {name}"))
}

/// The PostgreSQL service `stores` run on.
pub(crate) fn service(stores: &Stores) -> Result<&PgService, &'static str> {
    match &stores.backing {
        Backing::Postgres { service, .. } => Ok(service.as_ref()),
        Backing::Memory(_) => Err("not on PostgreSQL"),
    }
}

/// `user`, in `PROJECT`, holding `permissions`.
pub(crate) fn member(user: Uuid, permissions: &[&str]) -> InteractionProps {
    let mut props = InteractionProps::for_user(user.to_string(), Some(PROJECT.to_string()));
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: permissions
                .iter()
                .map(|p| UserPermission::allow(*p))
                .collect(),
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

fn master_admin() -> InteractionProps {
    let mut props = InteractionProps::for_user(OTHER_USER.to_string(), Some(PROJECT.to_string()));
    props.is_master_admin = true;
    props
}

/// The ids of the rows of `table` `props` reads, of those `query` matches.
pub(crate) async fn ids_read(
    service: &PgService,
    table: &'static PgTableDescriptor,
    query: Value,
    props: &InteractionProps,
) -> Result<Vec<String>, DbError> {
    let select = object(json!({"_id": true}));
    let mut ids: Vec<String> = service
        .find_by(
            table,
            object(query),
            Some(&select),
            None,
            0,
            100,
            props,
            false,
        )
        .await?
        .rows
        .iter()
        .filter_map(|row| row.get("_id").and_then(Value::as_str).map(str::to_string))
        .collect();
    ids.sort();
    Ok(ids)
}

/// Which providers of `ids` are their project's default.
async fn defaults(
    service: &PgService,
    ids: &[Uuid],
) -> Result<Vec<bool>, Box<dyn std::error::Error>> {
    let providers = table("LlmProvider")?;
    let select = object(json!({"_id": true, "isDefault": true}));
    let mut held = Vec::new();
    for id in ids {
        let row = service
            .find_one_by_id(providers, *id, Some(&select), &InteractionProps::root())
            .await?
            .ok_or("no provider")?;
        held.push(row.get("isDefault") == Some(&Value::Bool(true)));
    }
    Ok(held)
}

#[test]
fn every_hook_has_one_owner() -> TestResult {
    let mut registry = registry()?;
    assert_eq!(
        register_model_hooks(&mut registry, &ServerProductsSource::default()),
        Err(HookRegistryError::AlreadyRegistered("LlmProvider"))
    );
    // Who may change a Base URL is who its column says.
    let base_url = table("LlmProvider")?
        .find_column("baseUrl")
        .ok_or("no baseUrl")?;
    let mut permissions = base_url.update_permissions().to_vec();
    permissions.sort_unstable();
    assert_eq!(permissions, ["ProjectAdmin", "ProjectOwner"]);
    Ok(())
}

#[tokio::test]
async fn a_project_has_one_default_provider() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    stores
        .add_project(OTHER_PROJECT, &InMemoryProject::default())
        .await?;
    let service = service(&stores)?;
    let providers = table("LlmProvider")?;

    // A new provider is its project's default unless it says otherwise.
    let first = Uuid::new_v4();
    let created = service
        .create(
            providers,
            object(json!({"_id": first.to_string(), "projectId": PROJECT.to_string(), "name": "First", "llmType": "OpenAI"})),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(created.record.get("isDefault"), Some(&Value::Bool(true)));
    // One that says otherwise is not.
    let mut second = provider("Second", Some(PROJECT));
    second.is_default = false;
    stores.add_provider(&second).await?;
    // The next default takes it from the others - in its project only.
    let mut third = provider("Third", Some(PROJECT));
    third.is_default = true;
    stores.add_provider(&third).await?;
    let mut elsewhere = provider("Elsewhere", Some(OTHER_PROJECT));
    elsewhere.is_default = true;
    stores.add_provider(&elsewhere).await?;
    let mut global = provider("Global", None);
    global.is_default = true;
    global.is_global_llm = true;
    stores.add_provider(&global).await?;
    let all = [first, second.id, third.id, elsewhere.id, global.id];
    assert_eq!(
        defaults(service, &all).await?,
        [false, false, true, true, true]
    );

    // Made the default by an update, it takes it as well.
    let make_default = |query: Value, props: InteractionProps| {
        UpdateBy::new(object(query), object(json!({"isDefault": true})), props)
    };
    let updated = service
        .update_by(
            providers,
            make_default(json!({"_id": first.to_string()}), InteractionProps::root()),
        )
        .await?;
    assert_eq!(updated, 1);
    assert_eq!(
        defaults(service, &all).await?,
        [true, false, false, true, true]
    );
    // Two projects' providers at once: each stays its project's default.
    let mut fourth = provider("Fourth", Some(OTHER_PROJECT));
    fourth.is_default = false;
    stores.add_provider(&fourth).await?;
    let both = json!({"_id": {"_type": "Includes", "value": [second.id.to_string(), fourth.id.to_string()]}});
    service
        .update_by(providers, make_default(both, InteractionProps::root()))
        .await?;
    let all = [
        first,
        second.id,
        third.id,
        elsewhere.id,
        global.id,
        fourth.id,
    ];
    assert_eq!(
        defaults(service, &all).await?,
        [false, true, false, false, true, true]
    );
    // An update that makes none the default, or reaches none, leaves the others.
    service
        .update_by(
            providers,
            UpdateBy::new(
                object(json!({"_id": second.id.to_string()})),
                object(json!({"isDefault": false})),
                InteractionProps::root(),
            ),
        )
        .await?;
    let none = service
        .update_by(
            providers,
            make_default(
                json!({"_id": Uuid::new_v4().to_string()}),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(none, 0);
    assert_eq!(
        defaults(service, &all).await?,
        [false, false, false, false, true, true]
    );

    // A project owner changes where a provider is sent.
    let owner = member(USER, &["ProjectOwner"]);
    let moved = service
        .update_by(
            providers,
            UpdateBy::new(
                object(json!({"_id": first.to_string()})),
                object(json!({"baseUrl": "https://llm.example.com/v1"})),
                owner,
            ),
        )
        .await?;
    assert_eq!(moved, 1);

    // Since `ou-db-pg` runs `on_before_update` before column permissions (#14197),
    // a member who may edit providers but not their Base URL receives `BASE_URL_REFUSAL`
    // directly through `PgService::update_by`.
    let refused_via_service = service
        .update_by(
            providers,
            UpdateBy::new(
                object(json!({"_id": first.to_string()})),
                object(json!({"baseUrl": "https://attacker.example.com/v1"})),
                member(USER, &["ProjectMember", "EditLlmProvider"]),
            ),
        )
        .await;
    assert_eq!(
        refused_via_service.err(),
        Some(DbError::NotAuthorized(BASE_URL_REFUSAL.to_string()))
    );
    Ok(())
}

#[tokio::test]
async fn only_who_may_read_the_key_changes_the_base_url() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres().await?);
    let ctx = HookContext {
        service: service(&stores)?,
        table: table("LlmProvider")?,
    };
    let change = |props: InteractionProps| {
        UpdateBy::new(
            object(json!({"_id": Uuid::new_v4().to_string()})),
            object(json!({"baseUrl": "https://elsewhere.example.com"})),
            props,
        )
    };
    let refused = LlmProviderHooks
        .on_before_update(
            ctx,
            change(member(USER, &["ProjectMember", "EditLlmProvider"])),
        )
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::NotAuthorized(BASE_URL_REFUSAL.to_string()))
    );
    for props in [
        member(USER, &["ProjectAdmin"]),
        InteractionProps::root(),
        master_admin(),
    ] {
        LlmProviderHooks
            .on_before_update(ctx, change(props))
            .await?;
    }
    // A change that leaves the Base URL is anyone's the update lets through.
    LlmProviderHooks
        .on_before_update(
            ctx,
            UpdateBy::new(
                Map::new(),
                object(json!({"name": "Renamed"})),
                member(USER, &["ProjectMember"]),
            ),
        )
        .await?;
    Ok(())
}

/// The provider of `GLOBAL_LLM_PROVIDER_*` (#20673): what they set of it is written again as
/// OneUptime starts, and the provider with it.
#[tokio::test]
async fn what_the_environment_sets_of_its_provider_is_changed_there_alone() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    let (service, providers) = (service(&stores)?, table("LlmProvider")?);
    let mut the_environments = provider("Global LLM Provider", None);
    the_environments.id = Uuid::from_u128(GLOBAL_LLM_PROVIDER_ID);
    let mut added = provider("Added by hand", None);
    for provider in [&mut the_environments, &mut added] {
        provider.is_global_llm = true;
        stores.add_provider(provider).await?;
    }
    let (the_environments, added) = (the_environments.id, added.id);
    let admin = InteractionProps::master_admin(Some(USER.to_string()));
    let refusal = |to_be: &str| {
        DbError::BadData(format!("This global LLM provider cannot be {to_be} here: set by GLOBAL_LLM_PROVIDER_* in config.env (vllm.globalProvider, extraEnv in the Helm chart's values). Change it there and restart OneUptime."))
    };

    for change in [
        json!({"name": "Another"}),
        json!({"description": "Another"}),
        json!({"llmType": "Anthropic"}),
        json!({"baseUrl": "https://llm.example.com/v1"}),
        json!({"modelName": "another"}),
        json!({"fastModelName": "another"}),
        json!({"apiKey": "another"}),
    ] {
        for (id, answer) in [(the_environments, Err(refusal("changed"))), (added, Ok(1))] {
            let written = service
                .update_one_by_id(providers, id, object(change.clone()), None, &admin)
                .await;
            assert_eq!(written, answer, "{change}");
        }
    }
    // No variable sets these: they stay the administrators'.
    let theirs = json!({
        "additionalParams": {"temperature": 0.2},
        "requestTimeoutInSeconds": 300,
        "costPerMillionTokensInUSDCents": 20,
        "fastModelCostPerMillionTokensInUSDCents": 5,
    });
    let written = service
        .update_one_by_id(providers, the_environments, object(theirs), None, &admin)
        .await;
    assert_eq!(written, Ok(1));

    // It is not deleted either, alone or with others.
    for query in [
        json!({"_id": the_environments}),
        json!({"isGlobalLlm": true}),
    ] {
        let delete_by = DeleteBy::new(object(query), admin.clone());
        let deleted = service.delete_by(providers, delete_by).await;
        assert_eq!(deleted, Err(refusal("deleted")));
    }
    let deleted = service.delete_one_by_id(providers, added, false, &admin);
    assert_eq!(deleted.await, Ok(1));

    // OneUptime itself follows the variables.
    let root = InteractionProps::root();
    let renamed = object(json!({"name": "Renamed"}));
    let written = service.update_one_by_id(providers, the_environments, renamed, None, &root);
    assert_eq!(written.await, Ok(1));
    let deleted = service.delete_one_by_id(providers, the_environments, false, &root);
    assert_eq!(deleted.await, Ok(1));
    Ok(())
}

#[tokio::test]
async fn a_persons_ai_conversations_are_theirs() -> TestResult {
    let stores = ou_testkit::or_skip!(Stores::postgres_with(registry()?).await?);
    stores
        .add_project(PROJECT, &InMemoryProject::default())
        .await?;
    let pool = stores.pool().ok_or("no pool")?;
    let (mine, theirs) = (Uuid::new_v4(), Uuid::new_v4());
    for (conversation, user) in [(mine, USER), (theirs, OTHER_USER)] {
        sqlx::query(
            r#"INSERT INTO "AIConversation" ("_id", "version", "projectId", "title", "createdByUserId") VALUES ($1, 1, $2, 'Why is checkout down?', $3)"#,
        )
        .bind(conversation)
        .bind(PROJECT)
        .bind(user)
        .execute(pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "AIConversationMessage" ("_id", "version", "projectId", "conversationId", "userId", "role", "contentInMarkdown") VALUES ($1, 1, $2, $1, $3, 'User', 'Why?')"#,
        )
        .bind(conversation)
        .bind(PROJECT)
        .bind(user)
        .execute(pool)
        .await?;
        // The conversation's run, and an event of it.
        stores
            .add_run(conversation, PROJECT, InMemoryRun::default())
            .await?;
        sqlx::query(
            r#"INSERT INTO "AIRunEvent" ("_id", "version", "projectId", "aiRunId", "userId", "sequence", "eventType") VALUES ($1, 1, $2, $1, $3, 1, 'RunStarted')"#,
        )
        .bind(conversation)
        .bind(PROJECT)
        .bind(user)
        .execute(pool)
        .await?;
    }
    let service = service(&stores)?;
    let mut both = vec![mine.to_string(), theirs.to_string()];
    both.sort();
    let owner = member(USER, &["ProjectOwner"]);
    for name in ["AIConversation", "AIConversationMessage", "AIRunEvent"] {
        let records = table(name)?;
        assert_eq!(
            ids_read(service, records, json!({}), &owner).await?,
            [mine.to_string()]
        );
        assert_eq!(
            ids_read(service, records, json!({}), &InteractionProps::root()).await?,
            both
        );
        assert_eq!(
            ids_read(service, records, json!({}), &master_admin()).await?,
            both
        );
    }

    // A conversation's updates and deletes reach the person's own only; OneUptime's, every
    // one.
    let conversations = table("AIConversation")?;
    let ctx = HookContext {
        service,
        table: conversations,
    };
    let pinned = PersonalRecordHooks {
        user_column: "createdByUserId",
        pins_writes: true,
    };
    let every = json!({"_id": {"_type": "Includes", "value": both}});
    let rename = |props: InteractionProps| {
        UpdateBy::new(
            object(every.clone()),
            object(json!({"title": "Checkout"})),
            props,
        )
    };
    let update = pinned.on_before_update(ctx, rename(owner.clone())).await?;
    assert_eq!(
        update.update_by.query.get("createdByUserId"),
        Some(&json!(USER.to_string()))
    );
    let renamed = service
        .update_by(conversations, rename(InteractionProps::root()))
        .await?;
    assert_eq!(renamed, 2);
    let deleted = service
        .delete_by(
            conversations,
            DeleteBy::new(object(every.clone()), owner.clone()),
        )
        .await?;
    assert_eq!(deleted, 1);
    assert_eq!(
        ids_read(service, conversations, json!({}), &InteractionProps::root()).await?,
        [theirs.to_string()]
    );

    // Asked for by no person, they are refused.
    let anonymous = pinned
        .on_before_find(ctx, FindBy::new(Map::new(), InteractionProps::public()))
        .await;
    assert!(matches!(
        anonymous.err(),
        Some(DbError::NotAuthenticated(_))
    ));
    let api_key = InteractionProps::for_api_key(
        PROJECT.to_string(),
        Uuid::new_v4().to_string(),
        None::<String>,
    );
    let refused = pinned
        .on_before_update(ctx, UpdateBy::new(Map::new(), Map::new(), api_key.clone()))
        .await;
    assert_eq!(
        refused.err(),
        Some(DbError::NotAuthorized(
            AI_CONVERSATIONS_ARE_PERSONAL_MESSAGE.to_string()
        ))
    );
    let refused = pinned
        .on_before_delete(ctx, DeleteBy::new(Map::new(), api_key.clone()))
        .await;
    assert!(refused.is_err());
    // A message's writes are left to the update's own checks.
    let messages = PersonalRecordHooks {
        user_column: "userId",
        pins_writes: false,
    };
    let update = messages
        .on_before_update(ctx, UpdateBy::new(Map::new(), Map::new(), api_key.clone()))
        .await?;
    assert!(update.update_by.query.is_empty());
    let delete = messages
        .on_before_delete(ctx, DeleteBy::new(Map::new(), api_key))
        .await?;
    assert!(delete.delete_by.query.is_empty());
    // A provider's create is handed on as it came when it names its default.
    let create = LlmProviderHooks
        .on_before_create(
            HookContext {
                service,
                table: table("LlmProvider")?,
            },
            CreateBy::new(
                object(json!({"isDefault": false})),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(
        create.create_by.data.get("isDefault"),
        Some(&Value::Bool(false))
    );
    Ok(())
}

#[test]
fn project_ai_daily_limits_coerce_and_validate_as_node_does() -> TestResult {
    // NumericColumnValue coercion matches Node's `coerceNumericColumnValue`.
    assert_eq!(coerce_numeric_column_value(&json!("200000")), json!(200000));
    assert_eq!(coerce_numeric_column_value(&json!("  42  ")), json!(42));
    assert_eq!(coerce_numeric_column_value(&json!("1e5")), json!(100000));
    assert_eq!(coerce_numeric_column_value(&json!("1.5")), json!(1.5));
    assert_eq!(coerce_numeric_column_value(&json!("-0")), json!(0));
    assert_eq!(coerce_numeric_column_value(&json!("")), json!(""));
    assert_eq!(coerce_numeric_column_value(&json!("   ")), json!("   "));
    assert_eq!(coerce_numeric_column_value(&json!("abc")), json!("abc"));
    assert_eq!(coerce_numeric_column_value(&json!("NaN")), json!("NaN"));
    assert_eq!(
        coerce_numeric_column_value(&json!("Infinity")),
        json!("Infinity")
    );
    assert_eq!(coerce_numeric_column_value(&json!(null)), json!(null));
    assert_eq!(coerce_numeric_column_value(&json!(true)), json!(true));

    // Unrelated writes are untouched.
    let mut unrelated = object(json!({"name": "Acme"}));
    apply_ai_daily_limit_rules(&mut unrelated, false)?;
    assert_eq!(unrelated, object(json!({"name": "Acme"})));

    // Blank strings clear to null; numeric strings coerce to numbers (billing on).
    let mut coerced = object(json!({
        "aiDailyTokenLimit": "200000",
        "aiDailySpendLimitInUSD": " 25 "
    }));
    apply_ai_daily_limit_rules(&mut coerced, true)?;
    assert_eq!(coerced.get("aiDailyTokenLimit"), Some(&json!(200000)));
    assert_eq!(coerced.get("aiDailySpendLimitInUSD"), Some(&json!(25)));

    let mut cleared = object(json!({
        "aiDailyTokenLimit": "",
        "aiDailySpendLimitInUSD": "   "
    }));
    apply_ai_daily_limit_rules(&mut cleared, false)?;
    assert_eq!(cleared.get("aiDailyTokenLimit"), Some(&Value::Null));
    assert_eq!(cleared.get("aiDailySpendLimitInUSD"), Some(&Value::Null));

    // Invalid token limits are refused with TOKEN_LIMIT_ERROR.
    for bad in [
        json!(0),
        json!("0"),
        json!(-1),
        json!(1.5),
        json!("1.5"),
        json!(MAX_PROJECT_AI_DAILY_TOKEN_LIMIT + 1),
        json!("abc"),
        json!(true),
        json!({}),
    ] {
        let mut payload = object(json!({"aiDailyTokenLimit": bad}));
        assert_eq!(
            apply_ai_daily_limit_rules(&mut payload, true).err(),
            Some(DbError::BadData(TOKEN_LIMIT_ERROR.to_string()))
        );
    }

    // Invalid spend limits are refused with SPEND_LIMIT_ERROR.
    for bad in [
        json!(0),
        json!("0"),
        json!(-5),
        json!(2.5),
        json!("2.5"),
        json!(MAX_PROJECT_AI_DAILY_SPEND_LIMIT_IN_USD + 1),
        json!("nope"),
        json!(false),
    ] {
        let mut payload = object(json!({"aiDailySpendLimitInUSD": bad}));
        assert_eq!(
            apply_ai_daily_limit_rules(&mut payload, true).err(),
            Some(DbError::BadData(SPEND_LIMIT_ERROR.to_string()))
        );
    }

    // Spend limit cannot be set when billing is off, but clearing to null / blank is allowed.
    let mut spend_no_billing = object(json!({"aiDailySpendLimitInUSD": "10"}));
    assert_eq!(
        apply_ai_daily_limit_rules(&mut spend_no_billing, false).err(),
        Some(DbError::BadData(SPEND_LIMIT_NOT_BILLED_ERROR.to_string()))
    );
    let mut clear_spend_no_billing = object(json!({"aiDailySpendLimitInUSD": null}));
    apply_ai_daily_limit_rules(&mut clear_spend_no_billing, false)?;
    assert_eq!(
        clear_spend_no_billing.get("aiDailySpendLimitInUSD"),
        Some(&Value::Null)
    );

    Ok(())
}

#[tokio::test]
async fn project_ai_daily_limits_hooks_enforce_coercion_and_validation_on_postgres() -> TestResult {
    // Part 1: billing enabled -> numeric strings persist as integers, blank clears to NULL,
    // invalid values fail before hitting PostgreSQL.
    let mut hooks_billed = registry()?;
    hooks_billed.register("Project", Arc::new(ProjectAiDailyLimitsHooks::new(true)))?;
    let stores_billed = ou_testkit::or_skip!(Stores::postgres_with(hooks_billed).await?);
    let svc_billed = service(&stores_billed)?;
    let projects_table = table("Project")?;

    let created = svc_billed
        .create(
            projects_table,
            object(json!({
                "name": "Billed Co",
                "slug": format!("billed-{}", Uuid::new_v4()),
                "aiDailyTokenLimit": "200000",
                "aiDailySpendLimitInUSD": "25"
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    let project_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("missing created _id")?
        .to_string();
    assert_eq!(
        created.record.get("aiDailyTokenLimit"),
        Some(&json!(200000))
    );
    assert_eq!(
        created.record.get("aiDailySpendLimitInUSD"),
        Some(&json!(25))
    );

    // Updating with "0" fails with TOKEN_LIMIT_ERROR.
    let zero_err = svc_billed
        .update_by(
            projects_table,
            UpdateBy::new(
                object(json!({"_id": project_id})),
                object(json!({"aiDailyTokenLimit": "0"})),
                InteractionProps::root(),
            ),
        )
        .await;
    assert_eq!(
        zero_err.err(),
        Some(DbError::BadData(TOKEN_LIMIT_ERROR.to_string()))
    );

    // Updating with blank strings clears both columns to NULL in PostgreSQL.
    let updated = svc_billed
        .update_by(
            projects_table,
            UpdateBy::new(
                object(json!({"_id": project_id})),
                object(json!({
                    "aiDailyTokenLimit": "",
                    "aiDailySpendLimitInUSD": "   "
                })),
                InteractionProps::root(),
            ),
        )
        .await?;
    assert_eq!(updated, 1);

    let pool = stores_billed.pool().ok_or("no pool")?;
    let (tok, spend): (Option<i32>, Option<i32>) = sqlx::query_as(
        r#"SELECT "aiDailyTokenLimit", "aiDailySpendLimitInUSD" FROM "Project" WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&project_id)?)
    .fetch_one(pool)
    .await?;
    assert_eq!(tok, None);
    assert_eq!(spend, None);

    // Part 2: billing disabled -> spend limit refused, clearing spend limit allowed.
    let mut hooks_unbilled = registry()?;
    hooks_unbilled.register("Project", Arc::new(ProjectAiDailyLimitsHooks::new(false)))?;
    let stores_unbilled = ou_testkit::or_skip!(Stores::postgres_with(hooks_unbilled).await?);
    let svc_unbilled = service(&stores_unbilled)?;

    let create_spend_err = svc_unbilled
        .create(
            projects_table,
            object(json!({
                "name": "Self Hosted Co",
                "slug": format!("self-hosted-{}", Uuid::new_v4()),
                "aiDailySpendLimitInUSD": "10"
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await;
    assert_eq!(
        create_spend_err.err(),
        Some(DbError::BadData(SPEND_LIMIT_NOT_BILLED_ERROR.to_string()))
    );

    let self_hosted = svc_unbilled
        .create(
            projects_table,
            object(json!({
                "name": "Self Hosted Co",
                "slug": format!("self-hosted-{}", Uuid::new_v4()),
                "aiDailyTokenLimit": "500000",
                "aiDailySpendLimitInUSD": ""
            })),
            &InteractionProps::root(),
            Vec::new(),
        )
        .await?;
    assert_eq!(
        self_hosted.record.get("aiDailyTokenLimit"),
        Some(&json!(500000))
    );
    assert_eq!(
        self_hosted.record.get("aiDailySpendLimitInUSD"),
        Some(&Value::Null)
    );

    Ok(())
}
