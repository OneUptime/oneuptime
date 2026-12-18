//! Navigation destinations expand the existing external-link table safely.

type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

const MIGRATION: &str =
    include_str!("../migrations/1809354500101-AddStatusPageNavigationViews.sql");

#[test]
fn navigation_migration_uses_online_ddl() {
    assert!(ou_db_pg::validate_online_ddl(MIGRATION).is_empty());
}

#[tokio::test]
async fn navigation_migration_preserves_external_links_and_rejects_invalid_destinations(
) -> TestResult {
    let (database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_baseline_pool().await?);
    let mut connection = pool.acquire().await?;
    // Shadow the baseline table to exercise the exact migration without unrelated foreign keys.
    sqlx::raw_sql(
        r#"CREATE TEMP TABLE "StatusPageHeaderLink" ("link" varchar(100) NOT NULL);
        INSERT INTO "StatusPageHeaderLink" ("link") VALUES ('https://docs.example.com');"#,
    )
    .execute(&mut *connection)
    .await?;
    for _ in 0..2 {
        sqlx::raw_sql(MIGRATION).execute(&mut *connection).await?;
    }
    let existing: (String, bool) =
        sqlx::query_as(r#"SELECT "link", "isHidden" FROM "StatusPageHeaderLink""#)
            .fetch_one(&mut *connection)
            .await?;
    assert_eq!(existing, ("https://docs.example.com".to_string(), false));
    for path in [
        "/incidents",
        "/incidents?category=security",
        "/incidents?category=uncategorized",
        "/announcements",
        "/scheduled-events",
    ] {
        sqlx::query(r#"INSERT INTO "StatusPageHeaderLink" ("navigationPath") VALUES ($1)"#)
            .bind(path)
            .execute(&mut *connection)
            .await?;
    }
    for path in [
        "",
        "//example.com",
        "/incidents?category=",
        "/incidents?category=a&extra=b",
        "/announcements?category=a",
        "/incidents/123",
    ] {
        assert!(
            sqlx::query(r#"INSERT INTO "StatusPageHeaderLink" ("navigationPath") VALUES ($1)"#)
                .bind(path)
                .execute(&mut *connection)
                .await
                .is_err(),
            "accepted {path}"
        );
    }
    for sql in [
        r#"INSERT INTO "StatusPageHeaderLink" DEFAULT VALUES"#,
        r#"INSERT INTO "StatusPageHeaderLink" ("link", "navigationPath") VALUES ('https://example.com', '/incidents')"#,
    ] {
        assert!(sqlx::query(sql).execute(&mut *connection).await.is_err());
    }
    drop(connection);
    pool.close().await;
    drop(database);
    Ok(())
}
