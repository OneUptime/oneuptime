//! The service's SQL, and the refusals Postgres answers it with, against a real PostgreSQL
//! holding the Node release's schema (`OU_TEST_PG_URL`; skipped without it unless
//! `OU_TEST_REQUIRE_SERVICES=1`).

use ou_db_pg::{DbError, PostgresErrorTranslator};
use sqlx::PgPool;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const NO_PROJECT: &str = "99999999-9999-4999-8999-999999999999";
const MONITOR_STATUS: &str = "66666666-6666-4666-8666-666666666666";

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
    let mut query = sqlx::query(sqlx::AssertSqlSafe(sql));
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
    assert_eq!(
        taken.to_string(),
        "A Service with the same Project Id, Name already exists. Please use different values and try again."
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
    assert_eq!(
        missing.to_string(),
        "This request references Project that does not exist. Please check the request and try again."
    );

    // A monitor status a template still changes monitors to: archive it instead, when the
    // status's own service deletes it; the general words when another delete reached it.
    sqlx::query(
        "INSERT INTO \"MonitorStatus\" (_id, version, \"projectId\", name, slug, color, priority) \
         VALUES ($1::uuid, 1, $2::uuid, 'Degraded', 'degraded', '#ffaa00', 2)",
    )
    .bind(MONITOR_STATUS)
    .bind(PROJECT)
    .execute(&pool)
    .await?;
    sqlx::query(
        "INSERT INTO \"ScheduledMaintenanceTemplate\" \
         (_id, version, \"projectId\", title, slug, \"templateName\", \"changeMonitorStatusToId\") \
         VALUES ($1::uuid, 1, $2::uuid, 'Upgrade', 'upgrade', 'Upgrade', $3::uuid)",
    )
    .bind("55555555-5555-4555-8555-555555555555")
    .bind(PROJECT)
    .bind(MONITOR_STATUS)
    .execute(&pool)
    .await?;
    let delete = "DELETE FROM \"MonitorStatus\" WHERE _id = $1::uuid";
    let own = refusal(&pool, delete, &[MONITOR_STATUS], "MonitorStatus").await?;
    assert_eq!(
        own.to_string(),
        "This monitor status can't be deleted while Scheduled Maintenance Template records still have it. Archive it instead: nobody can pick it again, and everything that has it keeps it."
    );
    let reached = refusal(&pool, delete, &[MONITOR_STATUS], "Project").await?;
    assert_eq!(
        reached.to_string(),
        "This item cannot be deleted because Scheduled Maintenance Template records still reference it. Please delete those records first, and then try again."
    );

    // A value Postgres cannot read as a uuid.
    let bad_id = refusal(&pool, delete, &["not-a-uuid"], "MonitorStatus").await?;
    assert_eq!(bad_id.http_status(), 400);
    assert!(bad_id
        .to_string()
        .starts_with("An ID in this request is not valid."));
    Ok(())
}
