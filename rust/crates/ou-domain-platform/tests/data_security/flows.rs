//! The data map against a real PostgreSQL (#18845): what a project's services call is read from
//! the service map to its end, however many other links the project has, and a map that could
//! not be read removes nothing. A store's last use is the last call to it, by which the check of
//! sensitive data nobody uses judges it, and its flow ends thirty days after that (#20415).

use crate::support::{at, Harness, TestResult};
use chrono::Duration;
use ou_domain_platform::data_security::flows::compute_project_flows;
use ou_domain_platform::data_security::store::read_stores;
use serde_json::{json, Value};

const CHECKOUT: &str = "aaaaaaaa-1111-4222-8333-444444444444";

const FLOWS: &str = r#"SELECT "kind", "destination", "callCount" FROM "DataSecurityFlow"
    WHERE "projectId" = '{project}' ORDER BY "kind""#;
const ACCESS: &str = r#"SELECT "principal", "principalName", "lastUsedAt" = '2026-12-25T07:50:00Z'
      AS "isLastCall" FROM "DataStoreAccess"
    WHERE "projectId" = '{project}' AND "isSeenInTraces" = true ORDER BY "principalName""#;

/// When a service last used the store, as its row has it, and its issue of sensitive data nobody
/// uses: its status, and what the check saw.
const LAST_USE: &str = r#"SELECT
      to_char("lastActivityAt" AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') AS "lastUse",
      (SELECT concat_ws(': ', "status", "evidence") FROM "DataSecurityIssue"
       WHERE "checkId" = 'stale-sensitive-data') AS "issue"
    FROM "DataStore" WHERE "projectId" = '{project}'"#;

/// A store on `ledger.internal`, the service `checkout`, which calls it and a host outside, and
/// that call, on the map since November.
async fn sources(h: &Harness) -> TestResult {
    h.run(&[
        &format!(
            r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
               VALUES ('{CHECKOUT}', 1, '{{project}}', 'checkout', 'checkout')"#
        ),
        r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name", "slug",
               "databaseIdentifier", "dbSystem", "serverAddress")
           VALUES ('bbbbbbbb-1111-4222-8333-444444444444', 1, '{project}', 'ledger', 'ledger',
               'ledger', 'mysql', 'ledger.internal')"#,
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind",
               "databaseServerId", "isArchived")
           VALUES (1, '{project}', 'ledger', 'server:ledger', 'MySQL',
               'bbbbbbbb-1111-4222-8333-444444444444', false)"#,
        &format!(
            r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey",
                   "displayName", "identifyingAttributes", "resourceType", "resourceId")
               VALUES (1, '{{project}}', 'service', 'service-checkout', 'checkout',
                       '{{"service.name": "checkout"}}', 'Service', '{CHECKOUT}'),
                      (1, '{{project}}', 'database', 'database-ledger', 'ledger',
                       '{{"db.system.name": "mysql", "server.address": "ledger.internal"}}', null, null),
                      (1, '{{project}}', 'remote.service', 'remote-pay', 'pay',
                       '{{"server.address": "pay.example.com"}}', null, null)"#
        ),
        r#"INSERT INTO "InventoryItemRelationship" ("version", "createdAt", "projectId",
               "fromEntityKey", "toEntityKey", "relationshipType", "callCount", "lastSeenAt")
           VALUES (1, '2026-11-01', '{project}', 'service-checkout', 'database-ledger',
                   'depends-on', 42, '2026-12-25T07:50:00Z'),
                  (1, '2026-11-01', '{project}', 'service-checkout', 'remote-pay',
                   'depends-on', 7, '2026-12-25T07:50:00Z')"#,
    ])
    .await
}

async fn work_out_flows(h: &Harness, now: &str) -> TestResult {
    let stores = read_stores(&h.pool, h.project).await?;
    let day = Duration::days(1);
    compute_project_flows(&h.pool, None, h.project, &stores, day, at(now)).await?;
    Ok(())
}

/// What the calls of `checkout` make: `calls` to the store, seen last at ten to eight.
fn as_checkout_calls(calls: i64) -> (Vec<Value>, Vec<Value>) {
    (
        vec![
            json!({ "kind": "External Host", "destination": "pay.example.com", "callCount": 7 }),
            json!({ "kind": "Uses", "destination": "checkout", "callCount": calls }),
        ],
        vec![json!({ "principal": CHECKOUT, "principalName": "checkout", "isLastCall": true })],
    )
}

#[tokio::test]
async fn a_services_calls_are_found_behind_the_newer_links_of_many_pods() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    h.run(&[
        r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey")
           SELECT 1, '{project}', 'k8s.pod', 'pod-' || number FROM generate_series(1, 6000) number"#,
        r#"INSERT INTO "InventoryItemRelationship" ("version", "createdAt", "projectId",
               "fromEntityKey", "toEntityKey", "relationshipType", "lastSeenAt")
           SELECT 1, '2026-12-24', '{project}', 'pod-' || number, 'node-1', 'runs-on',
                  '2026-12-25T07:50:00Z'
           FROM generate_series(1, 6000) number"#,
    ])
    .await?;
    work_out_flows(&h, "2026-12-25T08:00:00Z").await?;
    assert_eq!(
        (h.read(FLOWS).await?, h.read(ACCESS).await?),
        as_checkout_calls(42)
    );
    Ok(())
}

#[tokio::test]
async fn every_call_of_the_map_is_read_and_those_to_one_store_add_up() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    // `checkout` uses 2,500 more databases of that server, each since before its last call to
    // the first one, and `worker` comes after all of them.
    h.run(&[
        r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey",
               "displayName", "identifyingAttributes")
           SELECT 1, '{project}', 'database', 'database-' || number, 'db ' || number,
                  jsonb_build_object('db.system.name', 'mysql', 'server.address',
                                     'ledger.internal', 'db.namespace', 'db' || number)
           FROM generate_series(1, 2500) number"#,
        r#"INSERT INTO "InventoryItem" ("version", "projectId", "entityType", "entityKey",
               "displayName") VALUES (1, '{project}', 'service', 'service-worker', 'worker')"#,
        r#"INSERT INTO "InventoryItemRelationship" ("version", "projectId", "fromEntityKey",
               "toEntityKey", "relationshipType", "callCount", "lastSeenAt")
           SELECT 1, '{project}', 'service-checkout', 'database-' || number, 'depends-on', 2,
                  '2026-12-25T05:00:00Z'
           FROM generate_series(1, 2500) number"#,
        r#"INSERT INTO "InventoryItemRelationship" ("version", "projectId", "fromEntityKey",
               "toEntityKey", "relationshipType", "callCount", "lastSeenAt")
           VALUES (1, '{project}', 'service-worker', 'database-ledger', 'depends-on', 3,
               '2026-12-25T07:50:00Z')"#,
    ])
    .await?;
    work_out_flows(&h, "2026-12-25T08:00:00Z").await?;
    let (mut flows, mut access) = as_checkout_calls(42 + 2500 * 2);
    flows.push(json!({ "kind": "Uses", "destination": "worker", "callCount": 3 }));
    access.push(json!({
        "principal": "service:worker", "principalName": "worker", "isLastCall": true,
    }));
    let by_destination = r#"SELECT "kind", "destination", "callCount" FROM "DataSecurityFlow"
        WHERE "projectId" = '{project}' ORDER BY "kind", "destination""#;
    assert_eq!(h.read(by_destination).await?, flows);
    assert_eq!(h.read(ACCESS).await?, access);
    Ok(())
}

#[tokio::test]
async fn a_service_map_that_cannot_be_read_removes_nothing() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    work_out_flows(&h, "2026-12-25T08:00:00Z").await?;
    let known = (h.read(FLOWS).await?, h.read(ACCESS).await?);
    assert_eq!(known, as_checkout_calls(42));

    // Forty days in which the map could not be read.
    h.run(&[r#"ALTER TABLE "InventoryItemRelationship" RENAME TO "OutOfReach""#])
        .await?;
    work_out_flows(&h, "2027-02-03T08:00:00Z").await?;
    assert_eq!((h.read(FLOWS).await?, h.read(ACCESS).await?), known);

    // It is read again, and the service has stopped calling.
    h.run(&[
        r#"ALTER TABLE "OutOfReach" RENAME TO "InventoryItemRelationship""#,
        r#"DELETE FROM "InventoryItemRelationship" WHERE "projectId" = '{project}'"#,
    ])
    .await?;
    work_out_flows(&h, "2027-02-03T08:10:00Z").await?;
    assert!(h.read(FLOWS).await?.is_empty());
    assert!(h.read(ACCESS).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn sensitive_data_no_service_uses_any_more_is_an_issue_while_other_calls_are_seen(
) -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    h.run(&[r#"UPDATE "DataStore" SET "sensitivityOverride" = 'Restricted'"#])
        .await?;
    let stands = |last_use: Option<&str>, issue: Option<&str>| {
        vec![json!({ "lastUse": last_use, "issue": issue })]
    };
    let used = Some("2026-12-25 07:50");
    h.evaluate(at("2026-12-25T08:00:00Z")).await?;
    assert_eq!(h.read(LAST_USE).await?, stands(used, None));

    // The service stops calling the store, and that call leaves the map. It still calls the host.
    h.run(&[
        r#"DELETE FROM "InventoryItemRelationship" WHERE "toEntityKey" = 'database-ledger'"#,
        r#"UPDATE "InventoryItemRelationship" SET "lastSeenAt" = '2027-03-24T07:50:00Z'"#,
    ])
    .await?;
    h.evaluate(at("2027-03-24T08:00:00Z")).await?;
    assert_eq!(h.read(LAST_USE).await?, stands(used, None));
    h.evaluate(at("2027-03-25T08:00:00Z")).await?;
    let unused = Some("Open: No service was seen using it for 90 days.");
    assert_eq!(h.read(LAST_USE).await?, stands(used, unused));

    // The traces stop: nobody can tell any more, and the issue stays.
    h.evaluate(at("2027-04-01T08:00:00Z")).await?;
    assert_eq!(h.read(LAST_USE).await?, stands(None, unused));

    // The service uses the store again.
    h.run(&[
        r#"INSERT INTO "InventoryItemRelationship" ("version", "projectId", "fromEntityKey",
               "toEntityKey", "relationshipType", "callCount", "lastSeenAt")
           VALUES (1, '{project}', 'service-checkout', 'database-ledger', 'depends-on', 1,
                   '2027-04-02T07:50:00Z')"#,
    ])
    .await?;
    h.evaluate(at("2027-04-02T08:00:00Z")).await?;
    assert_eq!(
        h.read(LAST_USE).await?,
        stands(
            Some("2027-04-02 07:50"),
            Some("Resolved: No service was seen using it for 90 days.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn a_call_was_last_seen_when_it_was_made_and_its_flow_ends_thirty_days_later() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    sources(&h).await?;
    // The map lists a call for a while after its last time.
    let seen = r#"SELECT "kind", to_char("lastSeenAt" AT TIME ZONE 'UTC', 'MM-DD HH24:MI') AS "seen"
                  FROM "DataSecurityFlow" ORDER BY "kind""#;
    let calls = [
        json!({ "kind": "External Host", "seen": "12-25 07:50" }),
        json!({ "kind": "Uses", "seen": "12-25 07:50" }),
    ];
    for now in ["2026-12-25T08:00:00Z", "2027-01-24T07:50:00Z"] {
        work_out_flows(&h, now).await?;
        assert_eq!(h.read(seen).await?, calls);
    }
    work_out_flows(&h, "2027-01-24T08:00:00Z").await?;
    assert!(h.read(seen).await?.is_empty());
    Ok(())
}
