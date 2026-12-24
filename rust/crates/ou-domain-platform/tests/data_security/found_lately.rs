//! How long what a scan found counts. The data in a store changes, and no scan reads all of it: what
//! one saw counts for thirty days, and so does the copy that two stores were found to be (#20415).
//! Where scans are further apart it counts until the next ones had their turn (#20517), and so it
//! does in a store that takes several scans to get around (#20554), a bucket of many folders too
//! (#20576).

use crate::cloud_responses::MockObjReader;
use crate::support::{at, Harness, TestResult};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::data_security::content_scan::findings::{record_content_scan, ScanOf};
use ou_domain_platform::data_security::content_scan::object_store::{
    sample_object_store, sample_storage_account,
};
use ou_domain_platform::data_security::content_scan::setup::scan_setup;
use serde_json::{json, Value};
use uuid::Uuid;

/// Customers, and the cards they pay with.
pub const CUSTOMERS: &str = "email,card_number
ann@acme.org,4211 9533 8740 9805
bob@acme.org,4490 4167 7552 7879
cyd@acme.org,4830 5287 8886 4088
dan@acme.org,4131 9529 5532 1407
eve@acme.org,4054 7030 2008 5805
fay@acme.org,4317 8900 4029 1498
";
/// People somebody made up.
const MADE_UP: &str = "email,plan
uma@acme.org,free
val@acme.org,pro
wes@acme.org,free
xia@acme.org,free
yan@acme.org,pro
zoe@acme.org,free
";

/// A scan of `store` at `now`, a bucket that holds `csv`.
async fn scan(h: &Harness, store: Uuid, csv: &str, now: DateTime<Utc>) -> TestResult {
    let service = &h.deps.service;
    let secret = service.encryption_secret();
    let setup = scan_setup(&h.pool, h.project, secret, Utc::now()).await?;
    let bucket = MockObjReader::with_file("people.csv", csv);
    let result = sample_object_store(&bucket, &[], None, &setup).await;
    let scan = ScanOf {
        project_id: h.project,
        data_store_id: store,
        started_at: now,
        probe_id: None,
    };
    record_content_scan(service, &h.pool, scan, &setup, &result, now).await?;
    Ok(())
}

/// A scan at `now` of `store`, a storage account of 25 containers or a bucket of 25 folders, the
/// first of which holds `csv`. It reads ten of them, from where the last one stopped.
async fn scan_a_part(
    h: &Harness,
    (store, is_bucket): (Uuid, bool),
    csv: &str,
    now: DateTime<Utc>,
) -> TestResult {
    let service = &h.deps.service;
    let secret = service.encryption_secret();
    let setup = scan_setup(&h.pool, h.project, secret, Utc::now()).await?;
    let names: Vec<String> = ('a'..='y').map(|letter| format!("c{letter}")).collect();
    let holds = |name: &str| {
        if name == "ca" {
            csv.to_string()
        } else {
            "id,plan\n1,free\n".to_string()
        }
    };
    // The test's days pass at once: what a scan knows of the files it read is left out.
    let state = h
        .read(&format!(
            r#"SELECT "contentScanState" - 'containers' - 'etags' AS "state" FROM "DataStore"
               WHERE "_id" = '{store}'"#
        ))
        .await?;
    let state = state[0]["state"].as_object();
    let result = if is_bucket {
        let files: Vec<(String, String)> = names
            .iter()
            .map(|name| (format!("{name}/people.csv"), holds(name)))
            .collect();
        let files: Vec<(&str, &str)> = files
            .iter()
            .map(|(key, csv)| (key.as_str(), csv.as_str()))
            .collect();
        sample_object_store(&MockObjReader::with_files(&files), &[], state, &setup).await
    } else {
        sample_storage_account(&names, &[], state, &setup, |name| {
            let file = MockObjReader::with_file("people.csv", &holds(name));
            Ok(Box::new(file))
        })
        .await?
    };
    assert_eq!(result.objects_read, 10);
    let scan = ScanOf {
        project_id: h.project,
        data_store_id: store,
        started_at: now,
        probe_id: None,
    };
    record_content_scan(service, &h.pool, scan, &setup, &result, now).await?;
    Ok(())
}

/// A production store, and one for tests.
pub async fn stores(h: &Harness) -> TestResult<[Uuid; 2]> {
    let [shop, test] = [Uuid::new_v4(), Uuid::new_v4()];
    h.run(&[&format!(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "environment", "isArchived")
           VALUES ('{shop}', 1, '{{project}}', 'shop', 'shop', 'AWS S3 Bucket', 'Production', false),
                  ('{test}', 1, '{{project}}', 'test', 'test', 'AWS S3 Bucket', 'Test', false)"#
    )])
    .await?;
    Ok([shop, test])
}

/// So many days after the first scan.
fn day(number: i64) -> DateTime<Utc> {
    at("2026-11-01T08:00:00Z") + Duration::days(number)
}

#[tokio::test]
async fn a_copy_whose_data_was_replaced_ends_thirty_days_after_a_scan_last_found_it() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [shop, test] = stores(&h).await?;
    let stands = r#"SELECT (SELECT jsonb_agg(jsonb_build_array("dataTypeIds", "lastSeenAt" = '2026-11-01T08:00:00Z'))
                            FROM "DataSecurityFlow") AS "copies",
                           (SELECT "status" FROM "DataSecurityIssue"
                            WHERE "checkId" = 'production-data-in-non-production') AS "issue",
                           (SELECT jsonb_agg(id ORDER BY id) FROM jsonb_object_keys("fingerprints") id) AS "kept"
                    FROM "DataStore" WHERE "name" = 'test'"#;
    let all = json!(["credit-card-number", "email-address"]);
    let cards = json!(["credit-card-number"]);

    // The first scans find the customers in both. Then the test store is given made-up people, and
    // no scan finds a card in it again.
    for (number, holds, copies, issue, kept) in [
        (0, CUSTOMERS, json!([[all, true]]), "Open", &all),
        (1, MADE_UP, json!([[cards, true]]), "Open", &all),
        (30, MADE_UP, json!([[cards, true]]), "Open", &all),
        (
            31,
            MADE_UP,
            Value::Null,
            "Resolved",
            &json!(["email-address"]),
        ),
    ] {
        scan(&h, shop, CUSTOMERS, day(number)).await?;
        scan(&h, test, holds, day(number)).await?;
        h.evaluate(day(number)).await?;
        let expected = json!({ "copies": copies, "issue": issue, "kept": kept });
        assert_eq!(h.read(stands).await?, [expected], "day {number}");
    }
    Ok(())
}

#[tokio::test]
async fn nothing_closes_while_a_scan_that_runs_every_thirty_days_is_due() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    h.run(&[
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "contentScanIntervalInHours")
           VALUES (1, '{project}', 720)"#,
    ])
    .await?;
    let [shop, test] = stores(&h).await?;
    let open = r#"SELECT store."name",
                         array_agg(issue."checkId"::text ORDER BY issue."checkId") AS "issues"
                  FROM "DataStore" store
                  JOIN "DataSecurityIssue" issue ON issue."dataStoreId" = store."_id"
                  WHERE issue."status" = 'Open' AND issue."checkId"
                      IN ('card-numbers-readable', 'production-data-in-non-production')
                  GROUP BY 1 ORDER BY 1"#;
    let cards = json!({ "name": "shop", "issues": ["card-numbers-readable"] });
    let copied = json!({
        "name": "test", "issues": ["card-numbers-readable", "production-data-in-non-production"],
    });
    scan(&h, shop, CUSTOMERS, day(0)).await?;
    scan(&h, test, CUSTOMERS, day(0)).await?;
    h.evaluate(day(0)).await?;
    assert_eq!(h.read(open).await?, [cards.clone(), copied.clone()]);

    // A month later both are due, and then one of them still is.
    h.evaluate(day(30) + Duration::hours(1)).await?;
    assert_eq!(h.read(open).await?, [cards.clone(), copied.clone()]);
    scan(&h, shop, CUSTOMERS, day(30) + Duration::hours(2)).await?;
    h.evaluate(day(30) + Duration::hours(2)).await?;
    assert_eq!(h.read(open).await?, [cards.clone(), copied.clone()]);

    // The test store was given made-up people. One scan may miss a card, and two do not.
    scan(&h, test, MADE_UP, day(31)).await?;
    h.evaluate(day(31)).await?;
    assert_eq!(h.read(open).await?, [cards.clone(), copied]);
    for store in [(shop, CUSTOMERS), (test, MADE_UP)] {
        scan(&h, store.0, store.1, day(62)).await?;
    }
    h.evaluate(day(62)).await?;
    assert_eq!(h.read(open).await?, [cards]);
    Ok(())
}

#[tokio::test]
async fn nothing_closes_before_a_big_store_was_read_around_twice_without_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [account, bucket] = [Uuid::new_v4(), Uuid::new_v4()];
    h.run(&[
        r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "contentScanIntervalInHours",
               "maxObjectsPerScan")
           VALUES (1, '{project}', 720, 10)"#,
        &format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                   "environment", "isArchived")
               VALUES ('{account}', 1, '{{project}}', 'account', 'account',
                       'Azure Storage Account', 'Production', false),
                      ('{bucket}', 1, '{{project}}', 'bucket', 'bucket', 'AWS S3 Bucket',
                       'Production', false)"#
        ),
    ])
    .await?;
    let issues = r#"SELECT store."name", issue."status" FROM "DataSecurityIssue" issue
                    JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
                    WHERE issue."checkId" = 'card-numbers-readable' ORDER BY 1"#;

    // The first container, or folder, is read by the first scan, the third, the sixth and the
    // eighth. The third finds the cards in it for the last time, and the ninth ends the second
    // round after it.
    for number in 1..=9 {
        let holds = if number <= 3 { CUSTOMERS } else { MADE_UP };
        let now = day(30 * (number - 1));
        for store in [(account, false), (bucket, true)] {
            scan_a_part(&h, store, holds, now).await?;
        }
        h.evaluate(now).await?;
        let status = if number < 9 { "Open" } else { "Resolved" };
        let expected = ["account", "bucket"].map(|name| json!({ "name": name, "status": status }));
        assert_eq!(h.read(issues).await?, expected, "scan {number}");
    }
    Ok(())
}

#[tokio::test]
async fn a_bucket_holds_the_records_of_all_its_files_whatever_a_scan_reads() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let [shop, _] = stores(&h).await?;
    let service = &h.deps.service;
    let shown = r#"SELECT "estimatedRecords" AS "records" FROM "DataStore" WHERE "name" = 'shop'"#;
    let [people, first, second] = ["people.csv", "days/2026-11-01.csv", "days/2026-11-02.csv"];

    // The second scan reads the new file and nothing else: the others have not changed.
    for (number, files, read, records) in [
        (0, &[people, first][..], 2, 12),
        (1, &[people, first, second][..], 1, 18),
        (2, &[people, first, second][..], 0, 18),
        (3, &[first, second][..], 0, 12),
    ] {
        let files: Vec<(&str, &str)> = files.iter().map(|file| (*file, CUSTOMERS)).collect();
        let bucket = MockObjReader::with_files(&files);
        let state = h
            .read(r#"SELECT "contentScanState" AS "state" FROM "DataStore" WHERE "name" = 'shop'"#)
            .await?;
        let state = state[0]["state"].as_object();
        let secret = service.encryption_secret();
        let setup = scan_setup(&h.pool, h.project, secret, Utc::now()).await?;
        let result = sample_object_store(&bucket, &[], state, &setup).await;
        assert_eq!(result.objects_read, read, "day {number}");
        let scan = ScanOf {
            project_id: h.project,
            data_store_id: shop,
            started_at: day(number),
            probe_id: None,
        };
        record_content_scan(service, &h.pool, scan, &setup, &result, day(number)).await?;
        let expected = json!({ "records": records });
        assert_eq!(h.read(shown).await?, [expected], "day {number}");
    }
    Ok(())
}
