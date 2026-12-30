//! Discovery against a real PostgreSQL: the stores of the cloud inventory, the Database product
//! and the service map, made, kept in step, archived once their source is gone and back once it
//! is - and the projects the schedules queue.

use crate::support::{at, texts, Harness, TestResult};
use chrono::Utc;
use ou_domain_platform::data_security::access::{AccessEntry, UnreadAccess};
use ou_domain_platform::data_security::discovery::{
    discover_project, record_cloud_reads, CloudStoreRead, DiscoveryResult,
};
use ou_domain_platform::data_security::issue_alerts::ISSUES_CLOSED_JOB;
use ou_domain_platform::data_security::kinds::kind;
use ou_domain_platform::data_security::schedules::{discovery_projects, evaluation_projects};
use ou_telemetry_jobs::liveness_sweeps::cleanup_stale_cloud_resources;
use ou_workers::execution::JobDeadline;
use serde_json::{json, Map, Value};
use uuid::Uuid;

const STORES: &str = r#"SELECT "name", "kind", "storeKey", "discoveredFrom", "environment", "region",
    "posture", "cloudTags", "isArchived", "lastSeenAt", "openIssueCount"
    FROM "DataStore" WHERE "projectId" = '{project}' ORDER BY "name""#;
const FEED: &str = r#"SELECT store."name", feed."dataStoreFeedEventType" AS "type",
    feed."feedInfoInMarkdown" AS "line" FROM "DataStoreFeed" feed
    JOIN "DataStore" store ON store."_id" = feed."dataStoreId"
    ORDER BY feed."createdAt", store."name""#;

/// An RDS instance of the cloud inventory, a database server, and two databases services talk to:
/// one the Database product has already, by its name.
pub(crate) async fn sources(h: &Harness) -> TestResult {
    h.run(&[
        r#"INSERT INTO "CloudAccount" ("version", "projectId", "name", "provider", "accountId")
           VALUES (1, '{project}', 'Main', 'aws', '111122223333')"#,
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudProvider", "cloudRegion", "cloudAccountId", "cloudResourceType",
               "providerResourceId", "cloudTags", "cloudProperties", "inventoriedAt")
           VALUES (1, '{project}', 'orders', 'orders', 'orders', 'aws', 'eu-west-1', '111122223333',
               'AWS::RDS::DBInstance', 'arn:aws:rds:eu-west-1:111122223333:db:orders',
               '{"env": "production"}',
               '{"StorageEncrypted": false, "PubliclyAccessible": true, "BackupRetentionPeriod": 7}',
               '2026-12-17T07:00:00Z'),
              (1, '{project}', 'web', 'web', 'web', 'aws', 'eu-west-1', '111122223333',
               'AWS::EC2::Instance', 'i-1', null, null, '2026-12-17T07:00:00Z')"#,
        r#"INSERT INTO "DatabaseServer" ("version", "projectId", "name", "slug", "databaseIdentifier",
               "dbSystem", "serverAddress")
           VALUES (1, '{project}', 'ledger.internal', 'ledger', 'ledger', 'mysql', 'ledger.internal')"#,
        r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey",
               "identifyingAttributes")
           VALUES (1, '{project}', 'database', 'a',
                   '{"db.system.name": "postgresql", "server.address": "shadow.internal", "db.namespace": "crm"}'),
                  (1, '{project}', 'database', 'b',
                   '{"db.system.name": "mysql", "server.address": "ledger.internal"}'),
                  (1, '{project}', 'service', 'c', '{"service.name": "web"}')"#,
    ])
    .await
}

#[tokio::test]
async fn a_projects_stores_are_found_kept_in_step_archived_and_restored() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    let found = discover_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    assert_eq!(
        found,
        DiscoveryResult {
            found: 3,
            created: 3,
            archived: 0
        }
    );
    let stores = h.read(STORES).await?;
    let orders = stores
        .iter()
        .find(|store| store["name"] == "orders")
        .ok_or("the inventory's database was not found")?;
    assert_eq!(
        (
            &orders["kind"],
            &orders["discoveredFrom"],
            &orders["environment"],
            &orders["region"],
            &orders["posture"],
        ),
        (
            &json!("AWS RDS Instance"),
            &json!("Cloud inventory"),
            &json!("Production"),
            &json!("eu-west-1"),
            &json!({
                "readAt": "2026-12-17T07:00:00.000Z",
                "encryptedAtRest": false,
                "publicNetworkAccess": true,
                "backupRetentionDays": 7,
                "backupsEnabled": true,
            }),
        )
    );
    // The database server is one store, though services' traces name it too.
    assert_eq!(
        texts(&stores, "name"),
        ["crm on shadow.internal", "ledger.internal", "orders"]
    );
    assert_eq!(
        texts(&stores, "discoveredFrom"),
        ["Service map", "Database product", "Cloud inventory"]
    );
    // Each has the project evaluated, once.
    let jobs = h.take_jobs().await?;
    assert_eq!(
        jobs,
        vec![(
            "DataSecurity:EvaluateProject".to_string(),
            json!({ "projectId": h.project.to_string() })
        )]
    );
    let feed = h.read(FEED).await?;
    assert_eq!(feed.len(), stores.len());
    assert!(feed.iter().all(|item| item["type"] == "DataStoreCreated"
        && item["line"]
            .as_str()
            .is_some_and(|line| line.ends_with(" was discovered by Data Security."))));

    // A quarter of an hour later nothing has changed: nothing is written, or queued.
    let again = discover_project(&h.deps, h.project, at("2026-12-17T08:15:00Z")).await?;
    assert_eq!((again.created, again.archived), (0, 0));
    assert_eq!(h.read(STORES).await?, stores);
    assert!(h.take_jobs().await?.is_empty());

    // The instance is made private, and a person says it is staging: what changed is written,
    // and what the person said stays.
    h.run(&[
        r#"UPDATE "DataStore" SET "environment" = 'Staging' WHERE "name" = 'orders'"#,
        r#"UPDATE "CloudResource" SET "cloudProperties" =
             '{"StorageEncrypted": false, "PubliclyAccessible": false, "BackupRetentionPeriod": 7}'
           WHERE "name" = 'orders'"#,
    ])
    .await?;
    discover_project(&h.deps, h.project, at("2026-12-17T08:30:00Z")).await?;
    let orders = h
        .read(r#"SELECT "environment", "posture"->'publicNetworkAccess' AS "public" FROM "DataStore" WHERE "name" = 'orders'"#)
        .await?;
    assert_eq!(
        orders,
        vec![json!({ "environment": "Staging", "public": false })]
    );
    assert_eq!(h.take_jobs().await?.len(), 1);

    // Gone from the inventory: archived, with its issues resolved - never deleted.
    h.run(&[
        r#"UPDATE "CloudResource" SET "isArchived" = true WHERE "name" = 'orders'"#,
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey",
               "checkId", "title", "severity", "status")
           SELECT 1, "projectId", "_id", 'k', 'no-owner', 'Nobody owns this sensitive store',
                  'Medium', 'Open' FROM "DataStore" WHERE "name" = 'orders'"#,
        r#"INSERT INTO "DataAsset" ("version", "projectId", "dataStoreId", "assetKey", "name",
               "lastCollectedAt", "lateAt")
           SELECT 1, "projectId", "_id", 'public.orders', 'orders', now(), now()
           FROM "DataStore" WHERE "name" = 'orders'"#,
    ])
    .await?;
    h.take_jobs().await?;
    let gone = discover_project(&h.deps, h.project, at("2026-12-17T08:45:00Z")).await?;
    assert_eq!((gone.created, gone.archived), (0, 1));
    // The project is evaluated without it, which takes its entry off Entity Criticality.
    let jobs = h.take_jobs().await?;
    assert!(
        jobs.iter()
            .any(|(name, _)| name == "DataSecurity:EvaluateProject"),
        "{jobs:?}"
    );
    assert_eq!(
        h.read(r#"SELECT store."isArchived", issue."status", issue."resolution"
                  FROM "DataStore" store JOIN "DataSecurityIssue" issue ON issue."dataStoreId" = store."_id""#)
            .await?,
        vec![json!({ "isArchived": true, "status": "Resolved", "resolution": "StoreArchived" })]
    );
    // Nobody reads its tables any more, so none of them is called late.
    assert_eq!(
        h.read(r#"SELECT "lastCollectedAt", "lateAt" FROM "DataAsset""#)
            .await?,
        vec![json!({ "lastCollectedAt": null, "lateAt": null })]
    );
    let feed = h.read(FEED).await?;
    let last = feed.last().ok_or("no feed")?;
    assert_eq!(last["type"], "DataStoreArchived");
    assert!(
        last["line"]
            .as_str()
            .is_some_and(|line| line.contains("https://app.example.com/dashboard/")
                && line.contains("is gone from its cloud account's inventory")),
        "{last}"
    );

    // And back once it is listed again, as the same store.
    h.run(&[r#"UPDATE "CloudResource" SET "isArchived" = false WHERE "name" = 'orders'"#])
        .await?;
    let back = discover_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert_eq!((back.created, back.archived), (0, 0));
    assert_eq!(
        h.read(r#"SELECT "isArchived" FROM "DataStore" WHERE "name" = 'orders'"#)
            .await?,
        vec![json!({ "isArchived": false })]
    );
    assert_eq!(
        h.read(FEED).await?.last().map(|item| item["type"].clone()),
        Some(json!("DataStoreRestored"))
    );
    Ok(())
}

/// A bucket with card numbers in it that anyone can read, with its open issue and alert, of an
/// AWS account whose connection last read and listed it eight days ago.
async fn bucket_of_an_account_that_cannot_be_read(h: &Harness) -> TestResult {
    h.run(&[
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "raiseAlertsForCriticalIssues")
           VALUES (1, '{project}', true)"#,
        r#"INSERT INTO "CloudConnection" ("version", "projectId", "name", "provider", "secrets",
               "pullState")
           VALUES (1, '{project}', 'Main', 'aws', '{}', jsonb_build_object('accountReads',
               jsonb_build_object('111122223333', jsonb_build_object(
                   'readSince', now() - interval '60 days', 'readAt', now() - interval '8 days',
                   'listedAt', now() - interval '8 days'))))"#,
        r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudRegion", "cloudAccountId",
               "cloudResourceType", "providerResourceId", "cloudConnectionId", "lastSeenAt",
               "inventoriedAt")
           SELECT 1, "projectId", 'invoices', 'invoices', 'invoices', 'resource', 'aws',
               'us-east-1', '111122223333', 'AWS::S3::Bucket', 'arn:aws:s3:::invoices', "_id",
               now() - interval '8 days', now() - interval '8 days'
           FROM "CloudConnection""#,
    ])
    .await?;
    discover_project(&h.deps, h.project, Utc::now()).await?;
    h.run(&[
        r#"UPDATE "DataStore" SET "environment" = 'Production', "configurationReadAt" = now(),
               "posture" = '{"readAt": "2026-12-17T07:00:00.000Z", "publicRead": true,
                   "publicReason": "its bucket policy allows everyone", "blockPublicAccess": false}'"#,
        r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
           SELECT 1, "projectId", "_id", 'a', 'credit-card-number', 'invoices.csv', 'High', 12, now()
           FROM "DataStore""#,
    ])
    .await?;
    h.evaluate(Utc::now()).await?;
    Ok(())
}

#[tokio::test]
async fn a_store_whose_account_cannot_be_read_stays_with_its_issues_and_alerts() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    bucket_of_an_account_that_cannot_be_read(&h).await?;
    let standing = async || -> TestResult<Vec<Value>> {
        cleanup_stale_cloud_resources(&h.deps, &JobDeadline::none()).await?;
        discover_project(&h.deps, h.project, Utc::now()).await?;
        h.run_waiting(ISSUES_CLOSED_JOB).await?;
        h.read(
            r#"SELECT store."isArchived" AS "archived", issue."status", issue."resolution",
                      state."name" AS "alert"
               FROM "DataSecurityIssue" issue
               JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
               JOIN "Alert" alert ON alert."_id" = issue."alertId"
               JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
               WHERE issue."checkId" = 'public-read'"#,
        )
        .await
    };
    assert_eq!(
        standing().await?,
        [json!({ "archived": false, "status": "Open", "resolution": null, "alert": "Identified" })]
    );

    // The account can be read again, and its listing does not have the bucket.
    h.run(&[
        r#"UPDATE "CloudConnection" SET "pullState" = jsonb_set("pullState",
               array['accountReads', '111122223333', 'listedAt'], to_jsonb(now()))"#,
    ])
    .await?;
    assert_eq!(
        standing().await?,
        [json!({
            "archived": true, "status": "Resolved", "resolution": "StoreArchived",
            "alert": "Resolved",
        })]
    );
    Ok(())
}

#[tokio::test]
async fn the_name_a_person_gave_a_store_stays_and_any_other_follows_its_source() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    // Services talk to a database that a cloud's read found, and that a person named since.
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "nameAtSource", "storeKey",
               "kind", "provider", "discoveredFrom")
           VALUES (1, '{project}', 'Read copy', 'replica.internal', 'cloud:aws:replica',
                   'AWS RDS Instance', 'aws', 'Cloud read')"#,
        r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey",
               "identifyingAttributes")
           VALUES (1, '{project}', 'database', 'd',
                   '{"db.system.name": "postgresql", "server.address": "replica.internal"}')"#,
    ])
    .await?;
    discover_project(&h.deps, h.project, at("2026-12-17T08:00:00Z")).await?;
    // The database a person named is not a second store, by the address services call it at.
    let all = h
        .read(r#"SELECT "name" FROM "DataStore" ORDER BY "name" COLLATE "C""#)
        .await?;
    assert_eq!(
        texts(&all, "name"),
        [
            "Read copy",
            "crm on shadow.internal",
            "ledger.internal",
            "orders"
        ]
    );
    let orders = r#"SELECT "name", "nameAtSource" FROM "DataStore"
        WHERE "providerResourceId" = 'arn:aws:rds:eu-west-1:111122223333:db:orders'"#;
    let named =
        |name: &str, at_source: &str| vec![json!({ "name": name, "nameAtSource": at_source })];
    assert_eq!(h.read(orders).await?, named("orders", "orders"));

    // Nobody changed the name: it follows the cloud's.
    h.run(&[r#"UPDATE "CloudResource" SET "name" = 'orders-eu' WHERE "name" = 'orders'"#])
        .await?;
    discover_project(&h.deps, h.project, at("2026-12-17T08:15:00Z")).await?;
    assert_eq!(h.read(orders).await?, named("orders-eu", "orders-eu"));

    // A person did: it stays, whatever the cloud's is.
    h.run(&[
        r#"UPDATE "DataStore" SET "name" = 'Customer orders' WHERE "name" = 'orders-eu'"#,
        r#"UPDATE "CloudResource" SET "name" = 'orders-v2' WHERE "name" = 'orders-eu'"#,
    ])
    .await?;
    for time in ["2026-12-17T08:30:00Z", "2026-12-17T08:45:00Z"] {
        discover_project(&h.deps, h.project, at(time)).await?;
        assert_eq!(h.read(orders).await?, named("Customer orders", "orders-v2"));
    }

    // Given the cloud's name, it follows that one again.
    h.run(&[
        r#"UPDATE "DataStore" SET "name" = 'orders-v2' WHERE "name" = 'Customer orders'"#,
        r#"UPDATE "CloudResource" SET "name" = 'orders-v3' WHERE "name" = 'orders-v2'"#,
    ])
    .await?;
    discover_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert_eq!(h.read(orders).await?, named("orders-v3", "orders-v3"));
    Ok(())
}

#[tokio::test]
async fn a_cloud_read_writes_the_posture_and_who_can_reach_each_store() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let connection = Uuid::new_v4();
    let reader = |principal: &str| AccessEntry {
        principal: principal.to_string(),
        principal_name: None,
        principal_type: "Role".to_string(),
        access_level: "Read".to_string(),
        granted_via: "IAM policy".to_string(),
        is_external: false,
        is_public: false,
        last_used_at: None,
        is_unused: false,
    };
    let read = |public: bool, readers: &[&str]| CloudStoreRead {
        kind: kind::AWS_S3_BUCKET,
        provider_resource_id: "arn:aws:s3:::invoices".to_string(),
        name: "invoices".to_string(),
        account_number: "111122223333".to_string(),
        region: Some("us-east-1".to_string()),
        tags: Some(Map::new()),
        posture: Map::from_iter([
            ("publicRead".to_string(), json!(public)),
            ("readAt".to_string(), json!("2026-12-17T07:59:00.000Z")),
        ]),
        access: readers.iter().map(|principal| reader(principal)).collect(),
        unread_access: UnreadAccess::default(),
        size_in_bytes: Some(5_000_000_000),
        object_count: Some(12),
    };
    let connection_row = format!(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ('{connection}', 1, '{{project}}', 'AWS', 'aws', '', true)"#
    );
    h.run(&[&connection_row]).await?;
    let first = at("2026-12-17T08:00:00Z");
    let recorded = record_cloud_reads(
        &h.deps,
        h.project,
        connection,
        "aws",
        &[read(true, &["role/app", "role/old"])],
        first,
    )
    .await?;
    assert_eq!(recorded, 1);
    const STORE: &str = r#"SELECT "name", "discoveredFrom", "exposure", "posture", "sizeInBytes",
        "configurationReadAt" FROM "DataStore""#;
    let stores = h.read(STORE).await?;
    assert_eq!(stores.len(), 1);
    assert_eq!(stores[0]["discoveredFrom"], "Cloud read");
    assert_eq!(stores[0]["exposure"], "Public");
    assert_eq!(stores[0]["sizeInBytes"], json!(5_000_000_000_i64));
    let access = r#"SELECT "principal" FROM "DataStoreAccess" WHERE "deletedAt" IS NULL ORDER BY "principal""#;
    assert_eq!(
        texts(&h.read(access).await?, "principal"),
        ["role/app", "role/old"]
    );

    // Read again, private now, and one role gone: both are written.
    let later = at("2026-12-17T20:00:00Z");
    record_cloud_reads(
        &h.deps,
        h.project,
        connection,
        "aws",
        &[read(false, &["role/app"])],
        later,
    )
    .await?;
    let stores = h.read(STORE).await?;
    assert_eq!(stores[0]["posture"]["publicRead"], false);
    assert_eq!(
        stores[0]["configurationReadAt"].as_str().map(at),
        Some(later)
    );
    assert_eq!(texts(&h.read(access).await?, "principal"), ["role/app"]);
    assert!(h
        .take_jobs()
        .await?
        .iter()
        .any(|(name, _)| name == "DataSecurity:EvaluateProject"));
    Ok(())
}

#[tokio::test]
async fn a_read_that_could_not_tell_keeps_what_is_known_of_a_store() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let connection = Uuid::new_v4();
    h.run(&[&format!(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
           VALUES ('{connection}', 1, '{{project}}', 'AWS', 'aws', '', true)"#
    )])
    .await?;
    let reader = |principal: &str, granted_via: &str, is_unused: bool| AccessEntry {
        principal: principal.to_string(),
        principal_type: "Role".to_string(),
        access_level: "Read".to_string(),
        granted_via: granted_via.to_string(),
        is_unused,
        ..AccessEntry::default()
    };
    let read = |access: Vec<AccessEntry>| CloudStoreRead {
        kind: kind::AWS_S3_BUCKET,
        provider_resource_id: "arn:aws:s3:::invoices".to_string(),
        name: "invoices".to_string(),
        account_number: "111122223333".to_string(),
        region: Some("eu-west-1".to_string()),
        tags: Some(Map::from_iter([("env".to_string(), json!("production"))])),
        posture: Map::from_iter([("publicRead".to_string(), json!(false))]),
        access,
        unread_access: UnreadAccess::default(),
        size_in_bytes: None,
        object_count: None,
    };
    let record = async |read: CloudStoreRead, day: &str| {
        record_cloud_reads(&h.deps, h.project, connection, "aws", &[read], at(day)).await
    };
    const STORE: &str = r#"SELECT "region", "cloudTags", "environment" FROM "DataStore""#;
    const READERS: &str = r#"SELECT concat_ws(' ', "principal", "isUnused") AS "reader"
        FROM "DataStoreAccess" WHERE "deletedAt" IS NULL ORDER BY "principal""#;
    let known = vec![
        reader("role/app", "Bucket policy", false),
        reader("role/old", "IAM policy ReadAll", true),
        reader("role/web", "IAM policy ReadAll", false),
    ];
    record(read(known), "2026-12-01T08:00:00Z").await?;
    let store = h.read(STORE).await?;
    assert_eq!(store[0]["region"], "eu-west-1");
    assert_eq!(store[0]["environment"], "Production");
    let readers = h.read(READERS).await?;
    assert_eq!(
        texts(&readers, "reader"),
        ["role/app f", "role/old t", "role/web f"]
    );

    // Neither where it is, nor its tags, nor what IAM grants could be read.
    let unread = || {
        let mut unread = read(vec![reader("role/app", "Bucket policy", false)]);
        unread.region = None;
        unread.tags = None;
        unread.unread_access.add(&["IAM policy "]);
        unread
    };
    record(unread(), "2026-12-02T08:00:00Z").await?;
    assert_eq!(h.read(STORE).await?, store);
    assert_eq!(h.read(READERS).await?, readers);
    let posture = h.read(r#"SELECT "posture" FROM "DataStore""#).await?;
    assert_eq!(
        posture[0]["posture"]["factsReadInPart"],
        json!(["access"]),
        "{posture:?}"
    );

    // Nobody has seen those grants for a month: they are no longer taken for so.
    record(unread(), "2027-01-02T08:00:00Z").await?;
    assert_eq!(texts(&h.read(READERS).await?, "reader"), ["role/app f"]);

    // A read of everything that finds one reader says that there is one.
    let app = reader("role/app", "Bucket policy", false);
    record(read(vec![app]), "2027-01-03T08:00:00Z").await?;
    let posture = h.read(r#"SELECT "posture" FROM "DataStore""#).await?;
    assert_eq!(posture[0]["posture"].get("factsReadInPart"), None);
    Ok(())
}

#[tokio::test]
async fn the_schedules_queue_the_projects_with_something_to_do() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let project = |name: &str, id: Uuid| {
        format!(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ('{id}', 1, '{name}', '{name}')"#
        )
    };
    let (idle, scanned, unchecked) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let store = |of: Uuid, kind: &str, from: &str| {
        format!(
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "discoveredFrom")
               VALUES (1, '{of}', 'x', '{}', '{kind}', '{from}')"#,
            Uuid::new_v4()
        )
    };
    h.run(&[
        &project("idle", idle),
        &project("scanned", scanned),
        &project("unchecked", unchecked),
        // Only sends telemetry, which no sweep finds.
        &store(scanned, "Logs", "Telemetry"),
        // Its checks are off.
        &store(unchecked, "PostgreSQL", "Service map"),
        &format!(
            r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "isConfigurationScanEnabled")
               VALUES (1, '{unchecked}', false)"#
        ),
        r#"INSERT INTO "DatabaseServer" ("version", "projectId", "name", "slug", "databaseIdentifier", "dbSystem")
           VALUES (1, '{project}', 'a', 'a', 'a', 'mysql')"#,
    ])
    .await?;
    let sorted = |mut ids: Vec<Uuid>| {
        ids.sort();
        ids
    };
    assert_eq!(
        sorted(discovery_projects(&h.pool).await?),
        sorted(vec![h.project, unchecked])
    );
    assert_eq!(evaluation_projects(&h.pool).await?, vec![scanned]);

    // The jobs queue one piece of work for each.
    h.job("DataSecurity:Discover", Value::Null).await?;
    h.job("DataSecurity:EvaluateAll", Value::Null).await?;
    let jobs = h.take_jobs().await?;
    let names: Vec<&str> = jobs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        [
            "DataSecurity:DiscoverProject",
            "DataSecurity:DiscoverProject",
            "DataSecurity:EvaluateProject"
        ]
    );
    assert_eq!(jobs[2].1, json!({ "projectId": scanned.to_string() }));

    // With both products a data store serves off on the server, neither queues anything.
    h.run(&[r#"UPDATE "GlobalConfig" SET "serverProducts" =
             '{"off": ["data-security", "data-observability"]}'"#])
        .await?;
    h.job("DataSecurity:Discover", Value::Null).await?;
    h.job("DataSecurity:EvaluateAll", Value::Null).await?;
    assert!(h.take_jobs().await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn gcs_bucket_is_one_store_across_inventory_and_read_and_existing_duplicates_merge(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let connection = Uuid::new_v4();
    let cloud_res_a = Uuid::new_v4();
    let cloud_res_b = Uuid::new_v4();
    let cloud_res_dup = Uuid::new_v4();
    h.run(&[
        &format!(
            r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "isEnabled")
               VALUES ('{connection}', 1, '{{project}}', 'GCP', 'gcp', '', true)"#
        ),
        // Bucket A: inventory runs FIRST (with /projects/_/buckets/ resource ID), then cloud read.
        &format!(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "cloudProvider",
                   "cloudRegion", "cloudAccountId", "cloudResourceType", "providerResourceId",
                   "resourceIdentifier", "cloudConnectionId", "inventoriedAt")
               VALUES ('{cloud_res_a}', 1, '{{project}}', 'bucket-alpha', 'bucket-alpha', 'gcp', 'us-central1',
                   'my-gcp-proj', 'gcs_bucket',
                   '//storage.googleapis.com/projects/_/buckets/bucket-alpha',
                   'bucket-alpha', '{connection}', '2026-12-17T10:00:00Z')"#
        ),
        // Bucket B: cloud read runs FIRST (with //storage.googleapis.com/NAME), then inventory.
        &format!(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "cloudProvider",
                   "cloudRegion", "cloudAccountId", "cloudResourceType", "providerResourceId",
                   "resourceIdentifier", "cloudConnectionId", "inventoriedAt")
               VALUES ('{cloud_res_b}', 1, '{{project}}', 'bucket-beta', 'bucket-beta', 'gcp', 'us-east1',
                   'my-gcp-proj', 'gcs_bucket',
                   '//storage.googleapis.com/projects/_/buckets/bucket-beta',
                   'bucket-beta', '{connection}', '2026-12-17T10:00:00Z')"#
        ),
    ])
    .await?;

    let gcs_read = |name: &str, region: &str| CloudStoreRead {
        kind: kind::GCP_STORAGE_BUCKET,
        provider_resource_id: format!("//storage.googleapis.com/{name}"),
        name: name.to_string(),
        account_number: "my-gcp-proj".to_string(),
        region: Some(region.to_string()),
        tags: None,
        posture: Map::from_iter([("publicRead".to_string(), json!(true))]),
        access: Vec::new(),
        unread_access: UnreadAccess::default(),
        size_in_bytes: Some(128),
        object_count: Some(4),
    };

    // Bucket B read first via cloud security read, then discover_project runs (seeing both A and B),
    // then Bucket A read via cloud security read.
    record_cloud_reads(
        &h.deps,
        h.project,
        connection,
        "gcp",
        &[gcs_read("bucket-beta", "us-east1")],
        at("2026-12-17T10:05:00Z"),
    )
    .await?;
    discover_project(&h.deps, h.project, at("2026-12-17T10:10:00Z")).await?;
    record_cloud_reads(
        &h.deps,
        h.project,
        connection,
        "gcp",
        &[gcs_read("bucket-alpha", "us-central1")],
        at("2026-12-17T10:15:00Z"),
    )
    .await?;

    let rows = h
        .read(
            r#"SELECT "name", "storeKey", "providerResourceId", "cloudResourceId"::text AS "cloudResourceId",
                      "configurationReadAt" IS NOT NULL AS "hasPosture"
               FROM "DataStore"
               WHERE "kind" = 'Google Cloud Storage Bucket' AND "deletedAt" IS NULL
               ORDER BY "name""#,
        )
        .await?;
    assert_eq!(
        rows.len(),
        2,
        "each bucket must be exactly one row: {rows:?}"
    );
    assert_eq!(rows[0]["name"], "bucket-alpha");
    assert_eq!(
        rows[0]["storeKey"],
        "cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/bucket-alpha"
    );
    assert_eq!(rows[0]["cloudResourceId"], cloud_res_a.to_string());
    assert_eq!(rows[0]["hasPosture"], true);
    assert_eq!(rows[1]["name"], "bucket-beta");
    assert_eq!(
        rows[1]["storeKey"],
        "cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/bucket-beta"
    );
    assert_eq!(rows[1]["cloudResourceId"], cloud_res_b.to_string());
    assert_eq!(rows[1]["hasPosture"], true);

    // Pre-existing duplicate pair: legacy inventory row (no posture, has a unique finding & issue)
    // alongside canonical cloud-read row (has posture, has its own finding & issue).
    let keeper_id = Uuid::new_v4();
    let donor_id = Uuid::new_v4();
    h.run(&[
        &format!(
            r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name", "slug", "cloudProvider",
                   "cloudRegion", "cloudAccountId", "cloudResourceType", "providerResourceId",
                   "resourceIdentifier", "cloudConnectionId", "inventoriedAt")
               VALUES ('{cloud_res_dup}', 1, '{{project}}', 'bucket-legacy', 'bucket-legacy', 'gcp', 'europe-west1',
                   'my-gcp-proj', 'gcs_bucket',
                   '//storage.googleapis.com/projects/_/buckets/bucket-legacy',
                   'bucket-legacy', '{connection}', '2026-12-17T10:00:00Z')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "discoveredFrom", "providerResourceId", "cloudConnectionId",
                   "configurationReadAt", "posture")
               VALUES ('{keeper_id}', 1, '{{project}}', 'bucket-legacy',
                   'cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/bucket-legacy',
                   'Google Cloud Storage Bucket', 'gcp', 'Cloud read',
                   '//storage.googleapis.com/bucket-legacy', '{connection}',
                   '2026-12-17T11:00:00Z', '{{"publicRead":true}}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "provider", "discoveredFrom", "providerResourceId", "cloudResourceId")
               VALUES ('{donor_id}', 1, '{{project}}', 'bucket-legacy',
                   'cloud:gcp:Google Cloud Storage Bucket://storage.googleapis.com/projects/_/buckets/bucket-legacy',
                   'Google Cloud Storage Bucket', 'gcp', 'Cloud inventory',
                   '//storage.googleapis.com/projects/_/buckets/bucket-legacy', '{cloud_res_dup}')"#
        ),
        &format!(
            r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "dataTypeId",
                   "findingKey", "locationKind", "location", "sensitivity")
               VALUES
                 (1, '{{project}}', '{keeper_id}', 'email', 'shared-key', 'Object', 'a.csv', 'Confidential'),
                 (1, '{{project}}', '{donor_id}', 'email', 'shared-key', 'Object', 'a.csv', 'Confidential'),
                 (1, '{{project}}', '{donor_id}', 'email', 'donor-only-key', 'Object', 'b.csv', 'Confidential')"#
        ),
        &format!(
            r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey",
                   "checkId", "checkGroup", "title", "severity", "status")
               VALUES
                 (1, '{{project}}', '{keeper_id}', '{keeper_id}|public-read', 'public-read', 'Exposure', 'Public', 'Critical', 'Open'),
                 (1, '{{project}}', '{donor_id}', '{donor_id}|public-read', 'public-read', 'Exposure', 'Public', 'Critical', 'Open'),
                 (1, '{{project}}', '{donor_id}', '{donor_id}|no-versioning', 'no-versioning', 'Recovery', 'Versioning off', 'Medium', 'Open')"#
        ),
    ])
    .await?;

    discover_project(&h.deps, h.project, at("2026-12-17T12:00:00Z")).await?;

    let merged_rows = h
        .read(
            r#"SELECT "_id"::text AS "id", "cloudResourceId"::text AS "cloudResourceId",
                      "configurationReadAt" IS NOT NULL AS "hasPosture",
                      "findingCount", "openIssueCount"
               FROM "DataStore"
               WHERE "name" = 'bucket-legacy' AND "deletedAt" IS NULL"#,
        )
        .await?;
    assert_eq!(
        merged_rows.len(),
        1,
        "duplicate pair must merge into one row: {merged_rows:?}"
    );
    assert_eq!(merged_rows[0]["id"], keeper_id.to_string());
    assert_eq!(merged_rows[0]["cloudResourceId"], cloud_res_dup.to_string());
    assert_eq!(merged_rows[0]["hasPosture"], true);
    assert_eq!(merged_rows[0]["findingCount"], 2);
    assert_eq!(merged_rows[0]["openIssueCount"], 2);

    let findings = h
        .read(&format!(
            r#"SELECT "findingKey" FROM "DataStoreFinding" WHERE "dataStoreId" = '{keeper_id}' ORDER BY "findingKey""#
        ))
        .await?;
    assert_eq!(
        texts(&findings, "findingKey"),
        ["donor-only-key", "shared-key"]
    );

    let issues = h
        .read(&format!(
            r#"SELECT "checkId", "issueKey" FROM "DataSecurityIssue" WHERE "dataStoreId" = '{keeper_id}' ORDER BY "checkId""#
        ))
        .await?;
    assert_eq!(texts(&issues, "checkId"), ["no-versioning", "public-read"]);
    assert_eq!(
        texts(&issues, "issueKey"),
        [
            format!("{keeper_id}|no-versioning"),
            format!("{keeper_id}|public-read"),
        ]
    );
    Ok(())
}
