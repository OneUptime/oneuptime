//! What no job deletes of the asset inventory, and what is back in its list once telemetry shows
//! it (`ou_db_pg::inventory_items`, #20444), over a real PostgreSQL.

use super::deleted_resource_limits::{id, stored};
use ou_db_pg::inventory_items::{bring_back, written_by_a_person_sql};
use ou_db_pg::testing::fresh_pool;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// Whether the item holds what a person wrote.
async fn is_written_on(pool: &PgPool, item: Uuid) -> Result<bool, sqlx::Error> {
    let sql = format!(
        r#"SELECT {} FROM "InventoryItem" AS i WHERE i."_id" = $1"#,
        written_by_a_person_sql("i")
    );
    sqlx::query_scalar(sqlx::AssertSqlSafe(sql))
        .bind(item)
        .fetch_one(pool)
        .await
}

/// A relationship from the item with the key `from` to the one with the key `to`.
async fn link(
    pool: &PgPool,
    number: u128,
    project: Uuid,
    ends: [&str; 2],
    of: Value,
) -> TestResult {
    let mut row = json!({ "fromEntityKey": ends[0], "toEntityKey": ends[1] });
    if let (Some(row), Some(of)) = (row.as_object_mut(), of.as_object()) {
        row.extend(of.clone());
    }
    stored(pool, "InventoryItemRelationship", id(number), project, row).await
}

#[tokio::test]
async fn custom_fields_a_description_and_links_drawn_by_hand_are_what_people_write() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (project, elsewhere, item) = (id(1), id(2), id(3));
    for project in [project, elsewhere] {
        stored(&pool, "Project", project, project, json!({})).await?;
    }
    stored(
        &pool,
        "InventoryItem",
        item,
        project,
        json!({ "entityKey": "till" }),
    )
    .await?;
    assert!(!is_written_on(&pool, item).await?);

    for (fields, is_value) in [
        (json!({ "tag": "SW-99" }), true),
        (json!({ "n": 0 }), true),
        (json!({ "b": false }), true),
        (json!({ "l": ["a"], "x": null }), true),
        (json!({}), false),
        (json!({ "tag": "" }), false),
        (json!({ "tag": null, "l": [] }), false),
        (json!("SW-99"), false),
        (Value::Null, false),
    ] {
        sqlx::query(r#"UPDATE "InventoryItem" SET "customFields" = $2 WHERE "_id" = $1"#)
            .bind(item)
            .bind(&fields)
            .execute(&pool)
            .await?;
        assert_eq!(is_written_on(&pool, item).await?, is_value, "{fields}");
    }
    for (description, is_text) in [("Rack 4", true), ("  ", false)] {
        sqlx::query(r#"UPDATE "InventoryItem" SET "description" = $2 WHERE "_id" = $1"#)
            .bind(item)
            .bind(description)
            .execute(&pool)
            .await?;
        assert_eq!(
            is_written_on(&pool, item).await?,
            is_text,
            "{description:?}"
        );
    }

    let by_hand = json!({ "source": "manual" });
    let found = json!({ "source": "discovered" });
    let taken_away = json!({ "source": "manual", "deletedAt": "2026-12-01T00:00:00Z" });
    link(&pool, 4, project, ["till", "store"], found).await?;
    link(&pool, 5, project, ["till", "printer"], taken_away).await?;
    link(&pool, 6, elsewhere, ["till", "store"], by_hand.clone()).await?;
    link(&pool, 7, project, ["other", "store"], by_hand.clone()).await?;
    assert!(!is_written_on(&pool, item).await?);
    for (number, ends) in [(8, ["till", "drawer"]), (9, ["drawer", "till"])] {
        link(&pool, number, project, ends, by_hand.clone()).await?;
        assert!(is_written_on(&pool, item).await?, "{ends:?}");
        sqlx::query(r#"DELETE FROM "InventoryItemRelationship" WHERE "_id" = $1"#)
            .bind(id(number))
            .execute(&pool)
            .await?;
    }
    assert!(!is_written_on(&pool, item).await?);
    Ok(())
}

/// Telemetry brings back what OneUptime archived. What a person archived stays archived, and the
/// item of a device that left its device manager stays with the device. One that was kept after its
/// record was deleted is telemetry's, whoever archived it.
#[tokio::test]
async fn what_oneuptime_archived_is_back_with_telemetry() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project = id(1);
    stored(&pool, "Project", project, project, json!({})).await?;
    let (then, later) = ("2026-11-01T00:00:00Z", "2026-12-01T00:00:00Z");
    let archived = |at: &str| json!({ "isArchived": true, "archivedAt": at });
    let listed = json!({ "isArchived": false });
    // Its name, its source, its record, and what became of the archive OneUptime made `then`.
    for (number, source, record, archive, after) in [
        (
            2,
            "discovered",
            Value::Null,
            archived(then),
            "discovered, listed",
        ),
        (
            3,
            "discovered",
            json!(id(20)),
            archived(then),
            "discovered, listed",
        ),
        (
            4,
            "inventory",
            Value::Null,
            archived(then),
            "discovered, listed",
        ),
        (
            5,
            "discovered",
            Value::Null,
            archived(later),
            "discovered, archived",
        ),
        (6, "discovered", Value::Null, listed, "discovered, listed"),
        (
            7,
            "inventory",
            json!(id(21)),
            archived(then),
            "inventory, archived",
        ),
    ] {
        let item = id(number);
        let mut row =
            json!({ "entityKey": number.to_string(), "source": source, "resourceId": record });
        if let (Some(row), Some(archive)) = (row.as_object_mut(), archive.as_object()) {
            row.extend(archive.clone());
        }
        stored(&pool, "InventoryItem", item, project, row).await?;
        sqlx::query(
            r#"UPDATE "InventoryItem" SET "autoArchivedAt" = $2::timestamptz WHERE "_id" = $1"#,
        )
        .bind(item)
        .bind(then)
        .execute(&pool)
        .await?;

        bring_back(&pool, item).await?;
        let (is, is_dated, is_marked): (String, bool, bool) = sqlx::query_as(
            r#"SELECT "source" || CASE WHEN "isArchived" THEN ', archived' ELSE ', listed' END,
                      "archivedAt" IS NOT NULL, "autoArchivedAt" IS NOT NULL
               FROM "InventoryItem" WHERE "_id" = $1"#,
        )
        .bind(item)
        .fetch_one(&pool)
        .await?;
        assert_eq!(is, after, "{number}");
        assert_eq!(is_dated, after.ends_with("archived"), "{number}");
        assert_eq!(is_marked, after == "inventory, archived", "{number}");
    }

    let kept = id(8);
    let row =
        json!({ "entityKey": "8", "source": "inventory", "isArchived": true, "archivedAt": then });
    stored(&pool, "InventoryItem", kept, project, row).await?;
    bring_back(&pool, kept).await?;
    let is: (String, bool) =
        sqlx::query_as(r#"SELECT "source", "isArchived" FROM "InventoryItem" WHERE "_id" = $1"#)
            .bind(kept)
            .fetch_one(&pool)
            .await?;
    assert_eq!(is, ("discovered".to_string(), true));
    Ok(())
}
