//! What the pages of Inventory are answered, read the way the Dashboard reads it
//! (`InventoryOverviewApi.ts`): each number is that of the list it opens.

use super::r3_t2_network_ai_pg::{
    build_harness, post_user, register_user, seed_project, TestHarness,
};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
};
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// The Overview as its page reads it (`parseInventoryOverview`).
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Overview {
    counts: Counts,
    counts_by_type: Vec<CountOfType>,
    recently_added: Vec<AddedItem>,
}

#[derive(Debug, Deserialize, PartialEq)]
struct Counts {
    total: u64,
    discovered: u64,
    mirrored: u64,
    manual: u64,
    stale: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CountOfType {
    entity_type: String,
    count: u64,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddedItem {
    #[serde(rename = "_id")]
    id: Uuid,
    display_name: String,
    entity_type: String,
    source: String,
    resource_type: String,
    first_seen_at: chrono::DateTime<chrono::Utc>,
    last_seen_at: Option<chrono::DateTime<chrono::Utc>>,
}

/// An item that was seen `first` ago for the first time and `last` ago for the last.
fn item(name: &str, entity_type: &str, source: &str, (first, last): (&str, &str)) -> Value {
    json!({
        "displayName": name,
        "entityType": entity_type,
        "source": source,
        "firstSeen": first,
        "lastSeen": last,
    })
}

fn but(mut item: Value, differs: &Value) -> Value {
    for (field, value) in differs.as_object().into_iter().flatten() {
        item[field.as_str()] = value.clone();
    }
    item
}

async fn store(pool: &PgPool, project: Uuid, items: &[Value]) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "InventoryItem"
             ("version", "projectId", "entityKey", "displayName", "entityType", "source",
              "resourceType", "firstSeenAt", "lastSeenAt", "isArchived",
              "identifyingAttributes", "descriptiveAttributes")
           SELECT 1, $1, "displayName", "displayName", "entityType", "source",
                  "resourceType", NOW() - "firstSeen"::interval, NOW() - "lastSeen"::interval,
                  COALESCE("isArchived", FALSE), "identifyingAttributes", "descriptiveAttributes"
             FROM jsonb_to_recordset($2) AS item(
                    "displayName" text, "entityType" text, "source" text, "resourceType" text,
                    "firstSeen" text, "lastSeen" text, "isArchived" boolean,
                    "identifyingAttributes" jsonb, "descriptiveAttributes" jsonb)"#,
    )
    .bind(project)
    .bind(json!(items))
    .execute(pool)
    .await?;
    Ok(())
}

/// How many items the list has when it is filtered by `query`.
async fn listed(pool: &PgPool, project: Uuid, query: Value) -> TestResult<u64> {
    let executor = Arc::new(SqlxPgExecutor::new(pool.clone(), None));
    let service = PgService::new(executor, PgServiceConfig::default());
    let items = find_table("InventoryItem").ok_or("the table of inventory items")?;
    let mut query = query.as_object().cloned().ok_or("a query")?;
    query.insert("projectId".to_string(), json!(project));
    let root = InteractionProps::root();
    let counted = service.count_by(items, query, None, &root, false).await?;
    Ok(counted.count)
}

/// Somebody who may do `permission` in the project, and nothing else.
fn person(harness: &TestHarness, project: Uuid, permission: &str) -> TestResult<String> {
    let permissions = vec![UserPermission::allow(permission)];
    register_user(&harness.resolver, project, Uuid::new_v4(), permissions)
}

#[tokio::test]
async fn the_overview_counts_every_item_as_the_list_behind_each_number_does() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    let project = seed_project(&pool, "Estate").await?;
    let elsewhere = seed_project(&pool, "Another estate").await?;
    let harness = build_harness(pool.clone(), project).await?;
    let managed = json!({ "resourceType": "ManagedDevice" });
    let switch = json!({ "resourceType": "NetworkDevice" });
    let reports = ("7 days", "1 minute");
    let items = [
        item("reports", "host", "discovered", reports),
        item("this-morning", "host", "discovered", ("6 days", "3 hours")),
        item("yesterday", "host", "discovered", ("5 days", "25 hours")),
        but(
            item("kiosk", "host", "inventory", ("4 days", "10 minutes")),
            &managed,
        ),
        but(
            item("lost-kiosk", "host", "inventory", ("3 days", "2 days")),
            &managed,
        ),
        // Neither has a heartbeat, so neither goes quiet.
        but(
            item(
                "switch",
                "network.device",
                "inventory",
                ("90 days", "90 days"),
            ),
            &switch,
        ),
        item("ups", "ups", "manual", ("80 days", "80 days")),
        but(
            item("retired", "host", "discovered", ("1 day", "1 day")),
            &json!({ "isArchived": true }),
        ),
        but(
            item("no-first-time", "host", "discovered", reports),
            &json!({ "firstSeen": null }),
        ),
    ];
    store(&pool, project, &items).await?;
    let theirs = item("theirs", "host", "discovered", ("1 hour", "1 minute"));
    store(&pool, elsewhere, &[theirs]).await?;
    sqlx::query(
        r#"INSERT INTO "InventoryItem"
             ("version", "projectId", "entityKey", "displayName", "entityType", "source",
              "firstSeenAt", "lastSeenAt")
           SELECT 1, $1, 'pod-' || nth, 'pod-' || nth, 'k8s.pod', 'discovered',
                  NOW() - INTERVAL '60 days', NOW() - INTERVAL '2 days'
             FROM generate_series(1, 20001) AS nth"#,
    )
    .bind(project)
    .execute(&pool)
    .await?;

    let reader = person(&harness, project, "InventoryViewer")?;
    let route = "/inventory-item/overview";
    let (status, answer) = post_user(&harness.app, route, &reader, project, json!({})).await?;
    assert_eq!(status, 200, "{answer}");
    let overview: Overview = serde_json::from_value(answer)?;

    let of = |narrowed: Value| {
        let list = but(json!({ "isArchived": false }), &narrowed);
        listed(&pool, project, list)
    };
    let of_the_lists = Counts {
        total: of(json!({})).await?,
        discovered: of(json!({ "source": "discovered" })).await?,
        mirrored: of(json!({ "source": "inventory" })).await?,
        manual: of(json!({ "source": "manual" })).await?,
        stale: of(json!({ "inventoryStatus": "stale" })).await?,
    };
    assert_eq!(overview.counts, of_the_lists);
    let expected = Counts {
        total: 20_009,
        discovered: 20_005,
        mirrored: 3,
        manual: 1,
        stale: 20_003,
    };
    assert_eq!(overview.counts, expected);

    let kinds = overview.counts_by_type.iter();
    let kinds: Vec<_> = kinds
        .map(|kind| (kind.entity_type.as_str(), kind.count))
        .collect();
    let expected = [
        ("host", 6),
        ("k8s.pod", 20_001),
        ("network.device", 1),
        ("ups", 1),
    ];
    assert_eq!(kinds, expected);

    let newest = &overview.recently_added;
    let names = newest.iter().map(|item| item.display_name.as_str());
    let names: Vec<_> = names.collect();
    let newest_first = [
        "lost-kiosk",
        "kiosk",
        "yesterday",
        "this-morning",
        "reports",
    ];
    assert_eq!(names[..5], newest_first);
    assert_eq!(names.len(), 8);
    assert!(newest
        .windows(2)
        .all(|pair| pair[0].first_seen_at >= pair[1].first_seen_at));
    let kiosk = &newest[1];
    let what = (kiosk.entity_type.as_str(), kiosk.source.as_str());
    assert_eq!(what, ("host", "inventory"));
    assert_eq!(kiosk.resource_type, "ManagedDevice");
    let quiet_for = chrono::Utc::now() - kiosk.last_seen_at.ok_or("its last check-in")?;
    assert!(quiet_for < chrono::Duration::minutes(30), "{quiet_for}");
    let stored: String =
        sqlx::query_scalar(r#"SELECT "displayName" FROM "InventoryItem" WHERE "_id" = $1"#)
            .bind(kiosk.id)
            .fetch_one(&pool)
            .await?;
    assert_eq!(stored, "kiosk");

    let outsider = person(&harness, project, "ReadHost")?;
    let (status, refused) = post_user(&harness.app, route, &outsider, project, json!({})).await?;
    assert_eq!(status, 422, "{refused}");
    Ok(())
}
