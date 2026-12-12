//! The service's SQL, and the refusals Postgres answers it with, against a real PostgreSQL
//! holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{DbError, PostgresErrorTranslator};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";

const INSERT_SERVICE: &str = "INSERT INTO \"Service\" (_id, version, \"projectId\", name, slug) \
     VALUES ($1::uuid, 1, $2::uuid, $3, $4)";

async fn insert_project(pool: &PgPool, id: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO \"Project\" (_id, version, name, slug) VALUES ($1::uuid, 1, 'Acme', $1)",
    )
    .bind(id)
    .execute(pool)
    .await?;
    Ok(())
}

/// The refusal of a write a real Postgres raised, as the service would answer it.
async fn refusal(
    pool: &PgPool,
    sql: &str,
    binds: &[&str],
    table: &str,
) -> Result<DbError, Box<dyn std::error::Error>> {
    let mut query = sqlx::query(sql);
    for bind in binds {
        query = query.bind(*bind);
    }
    match query.execute(pool).await {
        Ok(_) => Err(format!("Postgres wrote what it should refuse: {sql}").into()),
        Err(err) => Ok(PostgresErrorTranslator::translate_sqlx(&err, Some(table))),
    }
}

#[tokio::test]
async fn a_refused_write_is_told_by_the_key_postgres_names() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    insert_project(&pool, PROJECT).await?;
    sqlx::query(INSERT_SERVICE)
        .bind("22222222-2222-4222-8222-222222222222")
        .bind(PROJECT)
        .bind("checkout")
        .bind("checkout-1")
        .execute(&pool)
        .await?;

    // A second service of the same name in the project: the name is taken.
    let taken = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "33333333-3333-4333-8333-333333333333",
            PROJECT,
            "checkout",
            "checkout-2",
        ],
        "Service",
    )
    .await?;
    let DbError::NameTaken {
        key_columns,
        constraint,
        ..
    } = &taken
    else {
        return Err(format!("expected the name taken, got {taken:?}").into());
    };
    assert_eq!(key_columns, &["projectId", "name"]);
    assert_eq!(
        constraint.as_deref(),
        Some("IDX_80cd6d06b0ab8fbce9fea6d3bc")
    );

    // A service of a project that is not there names the table it is missing from.
    let missing = refusal(
        &pool,
        INSERT_SERVICE,
        &[
            "44444444-4444-4444-8444-444444444444",
            NO_PROJECT,
            "cart",
            "cart",
        ],
        "Service",
    )
    .await?;
    assert!(missing.to_string().contains("Project"), "{missing}");
    Ok(())
}
