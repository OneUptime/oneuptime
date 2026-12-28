//! Live PostgreSQL regression tests for `@TotalItemsBy` per-parent row limits (#21742):
//! `StatusPageHeaderLink` and `StatusPageFooterLink` allow at most 3 links per status page,
//! including under concurrent creates.

use futures::future::join_all;
use ou_db_pg::testing::{any_record, fresh_pool, store_record};
use ou_db_pg::{
    find_table, DbError, DeleteBy, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor,
};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

async fn seed(
    pool: &PgPool,
    table_name: &str,
    id: Uuid,
    project: Uuid,
    extra: Value,
) -> TestResult {
    let table = find_table(table_name).ok_or_else(|| format!("no table {table_name}"))?;
    let mut row = any_record(table, id, project, |col| !col.nullable);
    row.extend(extra.as_object().cloned().unwrap_or_default());
    store_record(pool, table_name, &row)
        .await
        .map_err(|err| format!("{table_name}: {err}").into())
}

fn link_row(project: Uuid, page: Uuid, idx: usize) -> Map<String, Value> {
    Map::from_iter([
        ("projectId".to_owned(), json!(project)),
        ("statusPageId".to_owned(), json!(page)),
        ("title".to_owned(), json!(format!("Link {idx}"))),
        (
            "link".to_owned(),
            json!(format!("https://example.com/link-{idx}")),
        ),
    ])
}

#[tokio::test]
async fn total_items_by_caps_header_and_footer_links_at_three_including_concurrent_creates(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let db = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    );

    let project = Uuid::new_v4();
    let page_a = Uuid::new_v4();
    let page_b = Uuid::new_v4();
    let page_concurrent = Uuid::new_v4();
    seed(&pool, "Project", project, project, json!({})).await?;
    for (page, slug) in [
        (page_a, "status-a"),
        (page_b, "status-b"),
        (page_concurrent, "status-race"),
    ] {
        seed(
            &pool,
            "StatusPage",
            page,
            project,
            json!({ "name": slug, "slug": slug }),
        )
        .await?;
    }

    let props = InteractionProps::root();

    for (table_name, expected_error) in [
        (
            "StatusPageHeaderLink",
            "This status page cannot have more than 3 header links",
        ),
        (
            "StatusPageFooterLink",
            "This status page cannot have more than 3 footer links",
        ),
    ] {
        let table = find_table(table_name).ok_or(table_name)?;
        let mut created_ids = Vec::new();
        for idx in 1..=3 {
            let res = db
                .create(table, link_row(project, page_a, idx), &props, Vec::new())
                .await?;
            let id = res
                .record
                .get("_id")
                .and_then(Value::as_str)
                .ok_or("missing _id")?
                .to_owned();
            created_ids.push(id);
        }

        // 4th link on the same status page must be refused with BadData + exact Node message.
        let fourth = db
            .create(table, link_row(project, page_a, 4), &props, Vec::new())
            .await;
        match fourth {
            Err(DbError::BadData(msg)) => assert_eq!(msg, expected_error),
            other => {
                return Err(format!(
                    "{table_name}: expected BadData({expected_error:?}), got {other:?}"
                )
                .into());
            }
        }

        // Soft-deleting one link frees a slot so a replacement succeeds, and the next fails again.
        let delete_query = Map::from_iter([("_id".to_owned(), json!(created_ids[0]))]);
        let deleted = db
            .delete_by(table, DeleteBy::new(delete_query, props.clone()))
            .await?;
        assert_eq!(deleted, 1);

        db.create(table, link_row(project, page_a, 5), &props, Vec::new())
            .await?;
        assert!(matches!(
            db.create(table, link_row(project, page_a, 6), &props, Vec::new())
                .await,
            Err(DbError::BadData(ref msg)) if msg == expected_error
        ));

        // Another status page gets its own independent quota of 3 links.
        for idx in 1..=3 {
            db.create(table, link_row(project, page_b, idx), &props, Vec::new())
                .await?;
        }
    }

    // Concurrency test: 8 parallel creates for the same status page must yield exactly 3 rows
    // and 5 BadData refusals.
    let header_table = find_table("StatusPageHeaderLink").ok_or("StatusPageHeaderLink")?;
    let expected_header_err = "This status page cannot have more than 3 header links";
    let attempts = (1..=8).map(|idx| {
        let db = &db;
        let props = &props;
        async move {
            db.create(
                header_table,
                link_row(project, page_concurrent, idx),
                props,
                Vec::new(),
            )
            .await
        }
    });
    let outcomes = join_all(attempts).await;
    let succeeded = outcomes.iter().filter(|r| r.is_ok()).count();
    let refused_expected = outcomes
        .iter()
        .filter(|r| matches!(r, Err(DbError::BadData(msg)) if msg == expected_header_err))
        .count();
    assert_eq!(succeeded, 3, "expected exactly 3 concurrent creates to win");
    assert_eq!(
        refused_expected, 5,
        "expected exactly 5 concurrent creates to fail with BadData"
    );

    let active_count: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*)::bigint FROM "StatusPageHeaderLink"
           WHERE "statusPageId" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(page_concurrent)
    .fetch_one(&pool)
    .await?;
    assert_eq!(active_count, 3);
    Ok(())
}
