//! Upgrade existing subscriber preferences without rewriting or removing their records.
use ou_db_pg::schema_migrations::product_schema_migrations;
use ou_db_pg::{plan_schema_migrations, run_schema_migrations, Baseline};
use uuid::Uuid;

#[test]
fn category_migration_uses_online_expand_only_ddl() -> Result<(), Box<dyn std::error::Error>> {
    let migration = product_schema_migrations()
        .into_iter()
        .find(|migration| migration.name == "AddStatusPageIncidentCategories")
        .ok_or("category migration")?;
    assert!(ou_db_pg::validate_online_ddl(&migration.sql).is_empty());
    assert!(!migration.sql.contains("DROP "));
    assert!(!migration.sql.contains("SET NOT NULL"));
    Ok(())
}

#[tokio::test]
async fn existing_subscribers_start_with_every_category_and_the_upgrade_is_repeatable(
) -> Result<(), Box<dyn std::error::Error>> {
    let Some(database) = ou_db_pg::testing::fresh_database().await? else {
        return Ok(());
    };
    let pool = database.connect().await?;
    let project = Uuid::new_v4();
    let page = Uuid::new_v4();
    let subscriber = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version") VALUES ($1, 'Project', $2, 1)"#,
    )
    .bind(project)
    .bind(project.to_string())
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "projectId", "name", "slug", "version") VALUES ($1, $2, 'Public status', $3, 1)"#)
        .bind(page).bind(project).bind(page.to_string()).execute(&pool).await?;
    sqlx::query(r#"INSERT INTO "StatusPageSubscriber" ("_id", "projectId", "statusPageId", "subscriberEmail", "version") VALUES ($1, $2, $3, 'existing@example.com', 1)"#)
        .bind(subscriber).bind(project).bind(page).execute(&pool).await?;
    let migrations = product_schema_migrations();
    assert!(
        !plan_schema_migrations(&pool, Baseline::embedded()?, &migrations)
            .await?
            .pending
            .is_empty()
    );
    run_schema_migrations(&pool, &migrations).await?;
    let all: bool = sqlx::query_scalar(r#"SELECT "isSubscribedToAllIncidentCategories" FROM "StatusPageSubscriber" WHERE "_id" = $1"#)
        .bind(subscriber).fetch_one(&pool).await?;
    assert!(all);
    let enabled: bool = sqlx::query_scalar(
        r#"SELECT "allowSubscribersToChooseIncidentCategories" FROM "StatusPage" WHERE "_id" = $1"#,
    )
    .bind(page)
    .fetch_one(&pool)
    .await?;
    assert!(!enabled);
    run_schema_migrations(&pool, &migrations).await?;
    assert!(
        plan_schema_migrations(&pool, Baseline::embedded()?, &migrations)
            .await?
            .pending
            .is_empty()
    );
    let email: String = sqlx::query_scalar(
        r#"SELECT "subscriberEmail" FROM "StatusPageSubscriber" WHERE "_id" = $1"#,
    )
    .bind(subscriber)
    .fetch_one(&pool)
    .await?;
    assert_eq!(email, "existing@example.com");
    pool.close().await;
    drop(database);
    Ok(())
}
