//! Which of a project's own SMS and call providers its messages go through: the default for SMS
//! and the one for calls, as they are switched on and off (`ProjectCallSMSConfigService`), on
//! PostgreSQL.

use super::leaving_a_project_pg::TestResult;
use ou_db_pg::metadata::find_table;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor, UpdateBy,
};
use ou_domain_core::hooks::{register_model_hooks_with_deps, CoreHookDeps};
use ou_model_hooks::ModelHookDeps;
use ou_schema_ir::PgTableDescriptor;
use ou_testkit::or_skip;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

/// A project's providers, written as the server writes them.
struct Providers {
    service: PgService,
    pool: PgPool,
    project: Uuid,
}

/// A provider's name, and whether it is a default, the one for SMS, and the one for calls.
type Defaults = (String, bool, bool, bool);

fn table() -> Result<&'static PgTableDescriptor, DbError> {
    find_table("ProjectCallSMSConfig")
        .ok_or_else(|| DbError::Database("no table holds the providers".to_string()))
}

fn row(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(row) => row,
        _ => Map::new(),
    }
}

fn is(name: &str, for_sms: bool, for_calls: bool) -> Defaults {
    (name.to_string(), for_sms || for_calls, for_sms, for_calls)
}

impl Providers {
    async fn on(pool: PgPool) -> TestResult<Self> {
        let mut hooks = PgHookRegistry::new();
        ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
        register_model_hooks_with_deps(&mut hooks, CoreHookDeps::default())?;
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "version")
               VALUES ($1, 'Shop', $1::text, 1)"#,
        )
        .bind(project)
        .execute(&pool)
        .await?;
        Ok(Self {
            service: PgService::new(
                Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
                PgServiceConfig {
                    hooks,
                    encryption_secret: "the installation's own secret".to_string(),
                    ..PgServiceConfig::default()
                },
            ),
            pool,
            project,
        })
    }

    /// Adds a provider with a gateway of the project's own, and what `more` says of it.
    async fn add(&self, name: &str, more: Value) -> Result<Uuid, DbError> {
        let mut provider = row(json!({
            "projectId": self.project,
            "name": name,
            "providerType": "Gateway",
            "usedFor": "Calls and SMS",
            // By its address: a name would be looked up.
            "providerConfig": { "url": "https://93.184.216.34/send" },
        }));
        provider.extend(row(more));
        let made = self
            .service
            .create(table()?, provider, &InteractionProps::root(), Vec::new())
            .await?;
        made.record
            .get("_id")
            .and_then(Value::as_str)
            .and_then(|id| Uuid::parse_str(id).ok())
            .ok_or_else(|| DbError::Database("the new provider has no id".to_string()))
    }

    /// Switches a provider's default on or off.
    async fn switch(&self, provider: Uuid, is_default: bool) -> Result<u64, DbError> {
        let change = row(json!({ "isProjectDefault": is_default }));
        self.service
            .update_by(
                table()?,
                UpdateBy::by_id(provider, change, InteractionProps::root()),
            )
            .await
    }

    async fn defaults(&self) -> TestResult<Vec<Defaults>> {
        Ok(sqlx::query_as(
            r#"SELECT "name", "isProjectDefault", "isProjectDefaultForSms",
                      "isProjectDefaultForCalls"
               FROM "ProjectCallSMSConfig" WHERE "projectId" = $1 ORDER BY "createdAt""#,
        )
        .bind(self.project)
        .fetch_all(&self.pool)
        .await?)
    }
}

#[tokio::test]
async fn a_provider_whose_default_is_switched_off_sends_nothing_any_more() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let providers = Providers::on(pool).await?;
    let first = providers.add("First", json!({})).await?;
    let second = providers.add("Second", json!({})).await?;
    assert_eq!(
        providers.defaults().await?,
        [is("First", true, true), is("Second", false, false)]
    );

    providers.switch(first, false).await?;
    assert_eq!(
        providers.defaults().await?,
        [is("First", false, false), is("Second", false, false)]
    );

    // One used for SMS alone takes them, and hands them back to the other default.
    providers.switch(second, true).await?;
    let sms = providers
        .add(
            "SMS",
            json!({ "usedFor": "SMS only", "isProjectDefault": true }),
        )
        .await?;
    assert_eq!(
        providers.defaults().await?,
        [
            is("First", false, false),
            is("Second", false, true),
            is("SMS", true, false),
        ]
    );
    providers.switch(sms, false).await?;
    assert_eq!(
        providers.defaults().await?,
        [
            is("First", false, false),
            is("Second", true, true),
            is("SMS", false, false),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_projects_first_provider_is_its_default_unless_it_is_told_not_to_be() -> TestResult {
    for (choice, is_default) in [
        (json!({}), true),
        (json!({ "isProjectDefault": null }), true),
        (json!({ "isProjectDefault": false }), false),
    ] {
        let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
        let providers = Providers::on(pool).await?;
        providers.add("First", choice.clone()).await?;
        assert_eq!(
            providers.defaults().await?,
            [is("First", is_default, is_default)],
            "{choice}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn two_made_the_default_at_once_leave_one() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let providers = Providers::on(pool).await?;
    let first = providers.add("First", json!({})).await?;
    let second = providers.add("Second", json!({})).await?;
    for _ in 0..8 {
        let (one, other) = tokio::join!(
            providers.switch(first, true),
            providers.switch(second, true)
        );
        one?;
        other?;
        let defaults = providers.defaults().await?;
        assert!(
            defaults == [is("First", true, true), is("Second", false, false)]
                || defaults == [is("First", false, false), is("Second", true, true)],
            "{defaults:?}"
        );
    }
    Ok(())
}
