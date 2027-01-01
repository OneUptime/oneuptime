//! What the hooks' tests share: a database copied from Node's baseline with a project and its
//! people in it, and a `PgService` that runs this crate's hooks, as the server builds one.

use ou_db_pg::{
    InteractionProps, PgHookRegistry, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor,
    UserPermission, UserTenantAccessPermission,
};
use ou_domain_incidents::hooks::{register_model_hooks, IncidentsHookDeps};
use ou_testkit::TestPgDatabase;
use serde_json::Value;
use sqlx::PgPool;
use std::sync::Arc;

pub type TestResult = Result<(), Box<dyn std::error::Error>>;

/// The stack these tests run on: 2 MiB, a quarter of a server thread's (8 MiB). Their creates run
/// hooks that create more inside them, and every such create's futures must fit the stack a
/// worker has, or a server would overflow it where these tests do (#15108). In an unoptimized
/// build the deepest of them needed under 1.5 MiB on 2026-12-19.
const DEEP_HOOKS_STACK_BYTES: usize = 2 * 1024 * 1024;

/// Runs `test` to its end on a runtime of its own, on a thread of [`DEEP_HOOKS_STACK_BYTES`].
pub fn on_a_deep_stack<F>(test: fn() -> F) -> TestResult
where
    F: std::future::Future<Output = TestResult> + 'static,
{
    let joined = std::thread::Builder::new()
        .stack_size(DEEP_HOOKS_STACK_BYTES)
        .spawn(move || -> Result<(), String> {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .map_err(|err| err.to_string())?
                .block_on(test())
                .map_err(|err| err.to_string())
        })?
        .join();
    match joined {
        Ok(result) => result.map_err(Into::into),
        Err(_) => Err("the test's thread panicked".into()),
    }
}

pub const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
/// A member of the project, its owner.
pub const USER_A: &str = "44444444-4444-4444-8444-444444444444";
/// Another member.
pub const USER_B: &str = "55555555-5555-4555-8555-555555555555";

/// A database copied from Node's baseline, with the projects and people the tests name.
pub async fn database() -> Result<Option<(TestPgDatabase, PgPool)>, Box<dyn std::error::Error>> {
    let Some((database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1::uuid, 1, 'Acme', 'acme')"#,
    )
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    for (id, email) in [(USER_A, "ada@example.com"), (USER_B, "bo@example.com")] {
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

/// A `PgService` on `pool` that runs this crate's hooks, on a server that bills nobody.
pub fn service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    service_with(pool, &IncidentsHookDeps::default())
}

/// A `PgService` on `pool` that runs this crate's hooks with `deps`.
pub fn service_with(
    pool: &PgPool,
    deps: &IncidentsHookDeps,
) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(&mut hooks, deps)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// A record from JSON.
pub fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

/// `user`, signed in to the project as its owner.
pub fn member(user: &str) -> InteractionProps {
    member_with(user, vec![UserPermission::allow("ProjectOwner")])
}

/// `user`, signed in to the project with these permissions in it.
pub fn member_with(user: &str, permissions: Vec<UserPermission>) -> InteractionProps {
    let mut props = InteractionProps::for_user(user, Some(PROJECT));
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
