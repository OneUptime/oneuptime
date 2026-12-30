//! `DataStore`: a store a person adds is checked, named by OneUptime and said on its timeline; it
//! takes its labels and owners from the project's rules; what a person changes is said too, has
//! the project evaluated, and makes a store due at once whose content may be scanned since
//! (#20406); and a deleted store's alerts end with it.

use crate::support::{
    admin, new_id, oneuptime, person, refusal, Harness, TestResult, ADA, PROJECT,
};
use ou_cache::CacheBackend as _;
use serde_json::{json, Value};
use uuid::Uuid;

/// The store's timeline: each item's event type, what it says and what it adds.
async fn feed_of(h: &Harness, store: &str) -> TestResult<Vec<(String, String, Option<String>)>> {
    Ok(sqlx::query_as(
        r#"SELECT "dataStoreFeedEventType", "feedInfoInMarkdown", "moreInformationInMarkdown"
           FROM "DataStoreFeed" WHERE "dataStoreId" = $1::uuid ORDER BY "createdAt", "dataStoreFeedEventType""#,
    )
    .bind(store)
    .fetch_all(&h.pool)
    .await?)
}

fn added(name: &str) -> Value {
    json!({ "projectId": PROJECT, "name": name, "kind": "PostgreSQL" })
}

async fn evaluations(h: &Harness) -> TestResult<usize> {
    Ok(h.jobs()
        .await?
        .iter()
        .filter(|(key, ..)| key.as_deref() == Some(&format!("data-security-evaluate-{PROJECT}")))
        .count())
}

#[tokio::test]
async fn a_store_a_person_adds_is_checked_and_said_on_its_timeline() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let refused = |with: Value| {
        let mut data = added("Orders");
        if let (Some(data), Some(with)) = (data.as_object_mut(), with.as_object()) {
            data.extend(with.clone());
        }
        let h = &h;
        async move { refusal(h.create("DataStore", data, &admin()).await) }
    };
    for (with, message) in [
        (json!({ "kind": "Filing cabinet" }), "Choose what kind of store it is."),
        (
            json!({ "kind": "Security Events" }),
            "OneUptime adds the Security Events store itself, once your project has such data.",
        ),
        (json!({ "name": "  " }), "Give the store a name."),
        (
            json!({ "environment": "Prod" }),
            "Choose the store's environment: Production, Staging, Development, Test or Unknown.",
        ),
        (
            json!({ "sensitivityOverride": "Secret" }),
            "Choose a sensitivity: Restricted, Confidential, Internal or Public.",
        ),
        (
            json!({ "connectionString": "mysql://reader:p@db/app" }),
            "Enter a PostgreSQL connection string, such as postgresql://reader:password@db.internal:5432/app.",
        ),
        (
            json!({ "kind": "AWS S3 Bucket", "probeConnectionVariable": "ORDERS" }),
            "Only a self-managed database is scanned with a connection string.",
        ),
        (
            json!({ "legalBasis": "Because" }),
            "Pick one of the listed values, then save it again.",
        ),
    ] {
        assert_eq!(refused(with).await, message);
    }
    assert_eq!(h.count("DataStore").await?, 0);

    let id = h
        .create(
            "DataStore",
            json!({
                "projectId": PROJECT,
                "name": " Orders ",
                "kind": "PostgreSQL",
                "environment": "Production",
                "connectionString": " postgresql://reader:p@db.internal:5432/app ",
            }),
            &admin(),
        )
        .await?;
    let row = h.row("DataStore", &id).await?;
    for (column, value) in [
        ("name", "Orders"),
        ("provider", "self-managed"),
        ("family", "Database"),
        ("discoveredFrom", "Manual"),
        // Nothing OneUptime has reads how exposed a database a person runs is (Node's
        // `getDataStoreExposureCheck`): it says so rather than wait for a check to come.
        ("exposure", "Can't be checked"),
    ] {
        assert_eq!(row[column], value, "{column}");
    }
    assert!(row["storeKey"]
        .as_str()
        .is_some_and(|key| key.starts_with("manual:")));
    assert!(!row["firstSeenAt"].is_null() && !row["lastSeenAt"].is_null());
    let feed = feed_of(&h, &id).await?;
    assert_eq!(feed.len(), 1);
    assert_eq!(feed[0].0, "DataStoreCreated");
    assert!(
        feed[0].1.starts_with("[Data Store Orders](") && feed[0].1.ends_with(" was added by hand."),
        "{}",
        feed[0].1
    );
    assert_eq!(evaluations(&h).await?, 1);
    Ok(())
}

#[tokio::test]
async fn a_new_store_takes_its_labels_and_owners_from_the_projects_rules() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (label, rule, owner_rule, team) = (new_id(), new_id(), new_id(), new_id());
    for (sql, binds) in [
        (
            r##"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color") VALUES ($1::uuid, 1, $2::uuid, 'Payments', $1, '#000000')"##,
            vec![label.as_str(), PROJECT],
        ),
        (
            r#"INSERT INTO "DataStoreLabelRule" ("_id", "version", "projectId", "name", "isEnabled", "cloudTagPattern") VALUES ($1::uuid, 1, $2::uuid, 'By team', TRUE, '^team=payments$')"#,
            vec![rule.as_str(), PROJECT],
        ),
        (
            r#"INSERT INTO "DataStoreLabelRuleAddLabel" ("dataStoreLabelRuleId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            vec![rule.as_str(), label.as_str()],
        ),
        // An owner rule for what the label rule labelled, and for names that start with "orders".
        (
            r#"INSERT INTO "DataStoreOwnerRule" ("_id", "version", "projectId", "name", "isEnabled", "nameRegexPattern") VALUES ($1::uuid, 1, $2::uuid, 'Payments owns orders', TRUE, '^orders')"#,
            vec![owner_rule.as_str(), PROJECT],
        ),
        (
            r#"INSERT INTO "DataStoreOwnerRuleMatchLabel" ("dataStoreOwnerRuleId", "labelId") VALUES ($1::uuid, $2::uuid)"#,
            vec![owner_rule.as_str(), label.as_str()],
        ),
        (
            r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug") VALUES ($1::uuid, 1, $2::uuid, 'Payments', $1)"#,
            vec![team.as_str(), PROJECT],
        ),
        (
            r#"INSERT INTO "DataStoreOwnerRuleTeam" ("dataStoreOwnerRuleId", "teamId") VALUES ($1::uuid, $2::uuid)"#,
            vec![owner_rule.as_str(), team.as_str()],
        ),
    ] {
        h.exec(sql, &binds).await?;
    }
    let found = |name: &str, team: &str| {
        json!({
            "projectId": PROJECT,
            "name": name,
            "kind": "AWS S3 Bucket",
            "storeKey": name,
            "cloudTags": { "team": team, "env": "prod" },
        })
    };
    let orders = h
        .create("DataStore", found("orders", "payments"), &oneuptime())
        .await?;
    let other = h
        .create("DataStore", found("orders-archive", "data"), &oneuptime())
        .await?;
    let labels: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataStoreLabel" WHERE "labelId" = $1::uuid"#,
    )
    .bind(&label)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(labels, vec![Uuid::parse_str(&orders)?]);
    let owned: Vec<Uuid> = sqlx::query_scalar(
        r#"SELECT "dataStoreId" FROM "DataStoreOwnerTeam" WHERE "teamId" = $1::uuid"#,
    )
    .bind(&team)
    .fetch_all(&h.pool)
    .await?;
    assert_eq!(owned, vec![Uuid::parse_str(&orders)?]);
    let feed = feed_of(&h, &orders).await?;
    let events: Vec<&str> = feed.iter().map(|(event, ..)| event.as_str()).collect();
    assert_eq!(
        events,
        ["DataStoreCreated", "LabelRuleExecuted", "OwnerRuleExecuted"]
    );
    assert!(feed[0].1.ends_with(" was discovered by Data Security."));
    assert_eq!(
        feed[1].2.as_deref(),
        Some("**Label rules that matched**: `By team`")
    );
    assert_eq!(feed_of(&h, &other).await?.len(), 1);
    Ok(())
}

#[tokio::test]
async fn what_a_person_changes_is_said_and_has_the_project_evaluated() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = h.create("DataStore", added("Orders"), &admin()).await?;
    h.clear_jobs().await?;
    // A description decides no check.
    h.update(
        "DataStore",
        &store,
        json!({ "description": "Every order" }),
        &admin(),
    )
    .await?;
    assert_eq!(evaluations(&h).await?, 0);
    h.update(
        "DataStore",
        &store,
        json!({
            "isPublicByDesign": true,
            "sensitivityOverride": "Restricted",
            "connectionString": "postgresql://reader:hunter2@db/app",
            "watchedPaths": "/exports/ \n raw",
        }),
        &admin(),
    )
    .await?;
    assert_eq!(evaluations(&h).await?, 1);
    let row = h.row("DataStore", &store).await?;
    assert_eq!(row["watchedPaths"], "exports/\nraw");
    let feed = feed_of(&h, &store).await?;
    let (event, line, more) = feed.last().ok_or("no feed")?;
    assert_eq!(event, "DataStoreUpdated");
    assert!(line.contains(" was updated by **"), "{line}");
    assert_eq!(
        more.as_deref(),
        Some("**Sensitivity Override**: Restricted\n\n**Public By Design**: On\n\n**Connection String** changed\n\n**Watched Paths** changed")
    );
    assert!(!format!("{feed:?}").contains("hunter2"));
    // OneUptime's own writes are not a person's: said by what makes them, and evaluated by it.
    h.clear_jobs().await?;
    h.update(
        "DataStore",
        &store,
        json!({ "environment": "Test" }),
        &oneuptime(),
    )
    .await?;
    assert_eq!(feed_of(&h, &store).await?.len(), feed.len());
    assert_eq!(evaluations(&h).await?, 0);
    // An archived store is judged no longer, which its project's lists have to follow. Whoever
    // runs the server may archive one, as the search for databases does.
    let mut operator = admin();
    operator.is_master_admin = true;
    h.update(
        "DataStore",
        &store,
        json!({ "isArchived": true }),
        &operator,
    )
    .await?;
    assert_eq!(evaluations(&h).await?, 1);

    // A search cluster's address is no PostgreSQL connection string, whoever else it would suit.
    assert!(refusal(
        h.update(
            "DataStore",
            &store,
            json!({ "connectionString": "https://reader:p@search:9200" }),
            &admin()
        )
        .await
    )
    .starts_with("Enter a PostgreSQL connection string"));
    Ok(())
}

#[tokio::test]
async fn a_probes_store_is_due_at_once_and_its_probe_told() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let probe = new_id();
    h.exec(
        r#"INSERT INTO "Probe" ("_id", "version", "name", "slug", "key", "probeVersion", "isGlobalProbe") VALUES ($1::uuid, 1, 'Office', $1, $1, '18.8.0', true)"#,
        &[&probe],
    )
    .await?;
    let mut data = added("Orders");
    data["scanProbeId"] = json!(probe);
    data["probeConnectionVariable"] = json!("ORDERS_DB");
    let store = h.create("DataStore", data, &admin()).await?;
    let due = |row: &serde_json::Map<String, Value>| {
        (
            !row["nextTableHealthCollectionAt"].is_null(),
            !row["nextContentScanAt"].is_null(),
        )
    };
    assert_eq!(due(&h.row("DataStore", &store).await?), (true, true));
    let told = h.cache.get(&format!("probe-pending-work:{probe}")).await?;
    assert!(
        told.as_deref().is_some_and(|told| told.contains("dataSecurity")
            && told.contains("dataObservability")),
        "{told:?}"
    );

    // Set aside by a claim, then turned on again: due now, not when the claim's wait ends.
    h.exec(
        r#"UPDATE "DataStore" SET "nextContentScanAt" = now() + interval '1 day', "nextTableHealthCollectionAt" = now() + interval '1 day' WHERE "_id" = $1::uuid"#,
        &[&store],
    )
    .await?;
    h.update(
        "DataStore",
        &store,
        json!({ "isContentScanEnabled": true }),
        &admin(),
    )
    .await?;
    let (scan, health): (bool, bool) = sqlx::query_as(
        r#"SELECT "nextContentScanAt" <= now(), "nextTableHealthCollectionAt" <= now() FROM "DataStore" WHERE "_id" = $1::uuid"#,
    )
    .bind(&store)
    .fetch_one(&h.pool)
    .await?;
    assert_eq!((scan, health), (true, false));
    Ok(())
}

/// Whether the store's content is due, whose next scan is put off for thirty days after.
async fn was_due(h: &Harness, store: &str) -> TestResult<bool> {
    let due = r#"SELECT "nextContentScanAt" <= now() FROM "DataStore" WHERE "_id" = $1::uuid"#;
    let due = sqlx::query_scalar(due).bind(store).fetch_one(&h.pool);
    let due = due.await?;
    h.exec(
        r#"UPDATE "DataStore" SET "nextContentScanAt" = now() + interval '30 days' WHERE "_id" = $1::uuid"#,
        &[store],
    )
    .await?;
    Ok(due)
}

#[tokio::test]
async fn a_store_is_due_at_once_when_a_change_of_it_lets_a_scan_in() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = h.create("DataStore", added("Orders"), &admin()).await?;
    let other = h.create("DataStore", added("Ledger"), &admin()).await?;
    for store in [&store, &other] {
        h.exec(
            r#"UPDATE "DataStore" SET "nextContentScanAt" = now() + interval '30 days' WHERE "_id" = $1::uuid"#,
            &[store],
        )
        .await?;
    }
    for (change, is_due) in [
        (json!({ "name": "Orders of the shop" }), false),
        (
            json!({ "connectionString": "postgresql://reader:p@db.example.com/orders" }),
            true,
        ),
        (json!({ "isContentScanEnabled": true }), false),
        (json!({ "isContentScanEnabled": false }), false),
        (json!({ "isContentScanEnabled": true }), true),
        (json!({ "connectionString": "" }), false),
    ] {
        h.update("DataStore", &store, change.clone(), &admin())
            .await?;
        assert_eq!(was_due(&h, &store).await?, is_due, "{change}");
        assert!(!was_due(&h, &other).await?, "{change}");
    }
    Ok(())
}

#[tokio::test]
async fn the_stores_of_a_connection_are_due_at_once_when_it_is_raised_or_turned_on() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let (raised, other) = (new_id(), new_id());
    let (store, elsewhere) = (new_id(), new_id());
    for (connection, store) in [(&raised, &store), (&other, &elsewhere)] {
        h.exec(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
               VALUES ($1::uuid, 1, $2::uuid, 'Production', 'aws', '{"dataSecurity": "configuration"}', '{}', true)"#,
            &[connection, PROJECT],
        )
        .await?;
        h.exec(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "cloudConnectionId", "nextContentScanAt")
               VALUES ($1::uuid, 1, $2::uuid, 'orders', $1, 'AWS S3 Bucket', $3::uuid, now() + interval '30 days')"#,
            &[store, PROJECT, connection],
        )
        .await?;
    }
    let level = |level: &str| json!({ "config": { "dataSecurity": level } });
    for (change, is_due) in [
        (level("content"), true),
        (level("content"), false),
        (json!({ "isEnabled": false }), false),
        (json!({ "isEnabled": true }), true),
        (level("configuration"), false),
        (json!({ "isEnabled": false }), false),
        (level("content"), false),
        (json!({ "isEnabled": true }), true),
        (json!({ "name": "Shop" }), false),
    ] {
        h.update("CloudConnection", &raised, change.clone(), &oneuptime())
            .await?;
        assert_eq!(was_due(&h, &store).await?, is_due, "{change}");
        assert!(!was_due(&h, &elsewhere).await?, "{change}");
    }
    Ok(())
}

#[tokio::test]
async fn the_tables_of_a_store_that_is_archived_or_stopped_are_not_judged() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    for (change, by, is_judged) in [
        (json!({ "isArchived": true }), oneuptime(), false),
        (json!({ "isTableHealthEnabled": false }), admin(), false),
        (
            json!({ "isTableHealthEnabled": true, "isArchived": false }),
            oneuptime(),
            true,
        ),
        (
            json!({ "description": "Orders of the shop" }),
            admin(),
            true,
        ),
    ] {
        let store = h.create("DataStore", added("Orders"), &admin()).await?;
        let table = new_id();
        h.exec(
            r#"INSERT INTO "DataAsset" ("_id", "version", "projectId", "dataStoreId", "assetKey", "name", "lastCollectedAt", "lateAt")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'public.orders', 'orders', now(), now())"#,
            &[&table, PROJECT, &store],
        )
        .await?;
        h.update("DataStore", &store, change.clone(), &by).await?;
        let table = h.row("DataAsset", &table).await?;
        assert_eq!(
            (
                table["lastCollectedAt"].is_null(),
                table["lateAt"].is_null()
            ),
            (!is_judged, !is_judged),
            "{change}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_deleted_stores_alerts_end_with_it_and_only_who_may_deletes() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let store = h.create("DataStore", added("Orders"), &admin()).await?;
    let issue = new_id();
    h.exec(
        r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status") VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 'k', 'public-read', 'Anyone can read it', 'Critical', 'Open')"#,
        &[&issue, PROJECT, &store],
    )
    .await?;
    h.raise_alert(&issue).await?;
    let reader = person(ADA, &["ReadDataStore"]);
    assert!(h.delete("DataStore", &store, &reader).await.is_err());
    assert!(h.exists("DataStore", &store).await?);
    h.clear_jobs().await?;
    h.delete("DataStore", &store, &admin()).await?;
    assert_eq!(
        evaluations(&h).await?,
        1,
        "its project is judged without it"
    );
    // The job that resolves the alert is written with the delete.
    let why = "its store was deleted".to_string();
    assert_eq!(h.ended_alerts().await?, [(issue, why)]);
    Ok(())
}
