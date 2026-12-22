//! A write that gives a column `null` stores NULL in it, whatever the column's type, over a real
//! PostgreSQL holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`): a create that leaves an optional reference or number
//! empty, and an update that clears one, as TypeORM writes them.

use ou_db_pg::{
    InteractionProps, PgRow, PgService, PgServiceConfig, PlanType, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use ou_schema_ir::{find_pg_table, PgTableDescriptor};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const OWNER: &str = "33333333-3333-4333-8333-333333333333";
const TEAM: &str = "44444444-4444-4444-8444-444444444444";
const PRODUCT: &str = "77777777-7777-4777-8777-777777777777";

fn table(name: &str) -> Result<&'static PgTableDescriptor, String> {
    find_pg_table(name).ok_or_else(|| format!("no table {name}"))
}

fn row(value: Value) -> PgRow {
    value.as_object().cloned().unwrap_or_default()
}

fn project_owner() -> InteractionProps {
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

/// The text of `column` in the row `id` of `table`, as PostgreSQL holds it.
async fn stored(
    pool: &PgPool,
    table_name: &str,
    column: &str,
    id: &str,
) -> Result<Option<String>, sqlx::Error> {
    let sql = format!("SELECT \"{column}\"::text FROM \"{table_name}\" WHERE _id = $1::uuid");
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(id)
        .fetch_one(pool)
        .await
}

#[tokio::test]
async fn a_null_is_stored_in_a_column_of_any_type() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let statements = [
        format!("INSERT INTO \"Project\" (_id, version, name, slug) VALUES ('{PROJECT}', 1, 'Acme', 'acme')"),
        format!("INSERT INTO \"User\" (_id, version, email, slug) VALUES ('{OWNER}', 1, 'owner@example.com', 'owner')"),
        format!("INSERT INTO \"Team\" (_id, version, \"projectId\", name, slug) VALUES ('{TEAM}', 1, '{PROJECT}', 'SRE', 'sre')"),
        format!("INSERT INTO \"DataProduct\" (_id, version, \"projectId\", name, \"ownerTeamId\", \"maxDataAgeInMinutes\", \"slaTargetPercentage\") VALUES ('{PRODUCT}', 1, '{PROJECT}', 'Orders', '{TEAM}', 60, 99.5)"),
    ];
    for sql in statements {
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .execute(&pool)
            .await?;
    }
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let owner = project_owner();

    // A create that leaves a reference and a number empty.
    let product = row(json!({
        "name": "Payments",
        "ownerTeamId": null,
        "maxDataAgeInMinutes": null,
    }));
    let created = service
        .create(table("DataProduct")?, product, &owner, vec![])
        .await?;
    let created_id = created
        .record
        .get("_id")
        .and_then(Value::as_str)
        .ok_or("the created product has no _id")?;
    for column in ["ownerTeamId", "maxDataAgeInMinutes"] {
        assert_eq!(
            stored(&pool, "DataProduct", column, created_id).await?,
            None
        );
    }

    // An update that clears a reference, a whole number and a decimal.
    let cleared = row(json!({
        "ownerTeamId": null,
        "maxDataAgeInMinutes": null,
        "slaTargetPercentage": null,
    }));
    let product = Uuid::parse_str(PRODUCT)?;
    assert_eq!(
        service
            .update_one_by_id(table("DataProduct")?, product, cleared, None, &owner)
            .await?,
        1
    );
    for column in ["ownerTeamId", "maxDataAgeInMinutes", "slaTargetPercentage"] {
        assert_eq!(stored(&pool, "DataProduct", column, PRODUCT).await?, None);
    }
    Ok(())
}
