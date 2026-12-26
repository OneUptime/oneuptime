//! Grouping against a real PostgreSQL: issues one module made are one group, which counts them as
//! they resolve, says when the last is fixed, and goes once nothing holds it.

use crate::support::{texts, Harness, TestResult};
use serde_json::{json, Value};

const GROUPS: &str = r#"SELECT "_id", "groupKey", "cause", "facts", "issueCount", "openIssueCount",
    "fixedAt" IS NOT NULL AS "isFixed" FROM "DataSecurityIssueGroup" WHERE "projectId" = '{project}'
    ORDER BY "groupKey""#;

/// Four buckets a module made and one it did not, each open to everyone; one's recovery too.
async fn buckets(h: &Harness) -> TestResult {
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "provider", "region", "cloudTags")
           SELECT 1, '{project}', name, name, 'AWS S3 Bucket', 'aws', region, tags::jsonb
           FROM (VALUES
             ('acme-site-01', 'eu-west-1', '{"module": "static-site", "terraform": "true"}'),
             ('acme-site-02', 'eu-west-1', '{"module": "static-site", "terraform": "true"}'),
             ('acme-site-03', 'us-east-1', '{"Module": "Static-Site", "terraform": "true"}'),
             ('ledger', 'eu-west-1', '{"team": "payments"}')) AS stores(name, region, tags)"#,
        // Opened a second apart, in the stores' order: the first store's tag names the group.
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status", "createdAt")
           SELECT 1, '{project}', "_id", "name" || check_id, check_id, check_id, 'High', 'Open',
                  NOW() + ROW_NUMBER() OVER (ORDER BY "name", check_id) * INTERVAL '1 second'
           FROM "DataStore", (VALUES ('public-read'), ('no-owner')) AS checks(check_id)"#,
    ])
    .await
}

async fn group(h: &Harness) -> TestResult<String> {
    h.job(
        "DataSecurity:GroupIssues",
        json!({ "projectId": h.project.to_string() }),
    )
    .await
}

/// Resolves the issues of these stores.
async fn fix(h: &Harness, stores: &str) -> TestResult {
    h.run(&[&format!(
        r#"UPDATE "DataSecurityIssue" SET "status" = 'Resolved' WHERE "checkId" = 'public-read'
           AND "dataStoreId" IN (SELECT "_id" FROM "DataStore" WHERE "name" IN ({stores}))"#
    )])
    .await
}

#[tokio::test]
async fn issues_one_module_made_are_one_group_to_the_end() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    buckets(&h).await?;
    group(&h).await?;
    let groups = h.read(GROUPS).await?;
    assert_eq!(groups.len(), 1, "{groups:?}");
    let made = &groups[0];
    assert_eq!(made["groupKey"], "public-read|aws|tag:module=static-site");
    assert_eq!(made["cause"], "Tags");
    assert_eq!(
        made["facts"],
        json!({
            "cause": "Tags",
            "checkId": "public-read",
            "tag": ["module", "static-site"],
            "tagRole": "Module",
            "tags": [["module", "static-site"]],
            "storeKind": "AWS S3 Bucket",
            "provider": "aws",
            "managedAsCode": "Terraform",
        })
    );
    assert_eq!(
        (
            &made["issueCount"],
            &made["openIssueCount"],
            &made["isFixed"]
        ),
        (&json!(3), &json!(3), &json!(false))
    );
    // A check that judges what a store holds, or whose it is, is no group's; nor is a bucket the
    // module did not make.
    let held = h
        .read(
            r#"SELECT store."name" FROM "DataSecurityIssue" issue
                 JOIN "DataStore" store ON store."_id" = issue."dataStoreId"
                 WHERE issue."dataSecurityIssueGroupId" IS NOT NULL ORDER BY store."name""#,
        )
        .await?;
    assert_eq!(
        texts(&held, "name"),
        ["acme-site-01", "acme-site-02", "acme-site-03"]
    );

    // Two fixed: the group is the same one, and says one is left.
    fix(&h, "'acme-site-01', 'acme-site-02'").await?;
    group(&h).await?;
    let groups = h.read(GROUPS).await?;
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0]["_id"], made["_id"]);
    assert_eq!(
        (&groups[0]["issueCount"], &groups[0]["openIssueCount"]),
        (&json!(3), &json!(1))
    );
    // The last fixed: it says so, and what waited to fix it expires.
    let group_id = made["_id"].as_str().unwrap_or_default().to_string();
    h.run(&[&format!(
        r#"INSERT INTO "DataSecurityAiProposal" ("version", "projectId", "dataSecurityIssueGroupId", "kind",
               "work", "safety", "title", "planKey", "planFingerprint", "autonomy", "status", "plan")
           SELECT 1, '{{project}}', '{group_id}', 'FixGroup', 'x', 'x', 'x', 'x', 'x', 'x', 'Proposed',
                  jsonb_build_object('issueIds', jsonb_agg("_id")) FROM "DataSecurityIssue"
           WHERE "dataSecurityIssueGroupId" = '{group_id}'"#
    )])
    .await?;
    fix(&h, "'acme-site-03'").await?;
    group(&h).await?;
    let groups = h.read(GROUPS).await?;
    assert_eq!(
        (&groups[0]["openIssueCount"], &groups[0]["isFixed"]),
        (&json!(0), &json!(true))
    );
    assert_eq!(
        h.read(r#"SELECT "status" FROM "DataSecurityAiProposal""#)
            .await?,
        vec![json!({ "status": "Expired" })]
    );
    let told: Vec<Value> = h
        .read(r#"SELECT "dataSecurityIssueFeedEventType" AS "type" FROM "DataSecurityIssueFeed""#)
        .await?;
    assert_eq!(texts(&told, "type"), ["AiProposalExpired"; 3]);

    // Its issues gone but one: nothing is left to group, and it goes.
    h.run(&[
        r#"DELETE FROM "DataSecurityIssueFeed""#,
        r#"DELETE FROM "DataSecurityIssue" WHERE "checkId" = 'public-read' AND "dataStoreId" IN
             (SELECT "_id" FROM "DataStore" WHERE "name" <> 'acme-site-03')"#,
        r#"UPDATE "DataSecurityIssueGroup" SET "openIssueCount" = 1"#,
    ])
    .await?;
    group(&h).await?;
    assert!(h.read(GROUPS).await?.is_empty());
    assert!(h
        .read(r#"SELECT 1 AS "one" FROM "DataSecurityIssue" WHERE "dataSecurityIssueGroupId" IS NOT NULL"#)
        .await?
        .is_empty());
    Ok(())
}

/// The company's name, which most stores have in theirs, is what made none of them. The groups of
/// it that were made before go, but for one that a fix was made of, which keeps what is resolved.
#[tokio::test]
async fn groups_of_a_word_that_most_stores_have_are_taken_apart() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "provider", "region")
           SELECT 1, '{project}', name, name, 'AWS S3 Bucket', 'aws', 'eu-west-1'
           FROM (VALUES ('acme-invoices'), ('acme-photos'), ('acme-hr-documents'),
                        ('acme-static-site-ap'), ('acme-static-site-eu'), ('acme-static-site-us')) AS stores(name)"#,
        r#"INSERT INTO "DataSecurityIssueGroup" ("version", "projectId", "groupKey", "checkId", "cause",
               "facts", "issueCount", "openIssueCount", "groupedAt")
           SELECT 1, '{project}', check_id || '|aws|name:acme-*', check_id, 'NamePattern',
                  jsonb_build_object('cause', 'NamePattern', 'checkId', check_id, 'pattern', 'acme-*'), 6, 5, NOW()
           FROM (VALUES ('access-not-logged'), ('public-read')) AS checks(check_id)"#,
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title",
               "severity", "status", "dataSecurityIssueGroupId")
           SELECT 1, '{project}', store."_id", store."name" || made."checkId", made."checkId", made."checkId", 'High',
                  CASE store."name" WHEN 'acme-photos' THEN 'Resolved' ELSE 'Open' END, made."_id"
           FROM "DataStore" store CROSS JOIN "DataSecurityIssueGroup" made"#,
        r#"INSERT INTO "DataSecurityAiProposal" ("version", "projectId", "dataSecurityIssueGroupId", "kind",
               "work", "safety", "title", "planKey", "planFingerprint", "autonomy", "status", "plan")
           SELECT 1, '{project}', made."_id", 'FixGroup', 'x', 'x', 'x', made."checkId", 'x', 'x',
                  CASE made."checkId" WHEN 'public-read' THEN 'Applied' ELSE 'Proposed' END,
                  jsonb_build_object('issueIds', (SELECT jsonb_agg("_id") FROM "DataSecurityIssue"
                                                  WHERE "dataSecurityIssueGroupId" = made."_id"))
           FROM "DataSecurityIssueGroup" made"#,
    ])
    .await?;
    group(&h).await?;

    let mut held: Vec<Value> = h
        .read(GROUPS)
        .await?
        .iter()
        .map(|made| json!([made["groupKey"], made["issueCount"], made["openIssueCount"]]))
        .collect();
    held.sort_by_key(Value::to_string);
    let expected = [
        json!(["access-not-logged|aws|name:*-site-*", 3, 3]),
        json!(["public-read|aws|name:*-site-*", 3, 3]),
        json!(["public-read|aws|name:acme-*", 1, 0]),
    ];
    assert_eq!(held, expected);
    // The fix that was made stays on record. The one that waited expired, and its issues say so.
    let left = h
        .read(r#"SELECT "status" FROM "DataSecurityAiProposal""#)
        .await?;
    assert_eq!(texts(&left, "status"), ["Applied"]);
    let told = h
        .read(
            r#"SELECT feed."dataSecurityIssueFeedEventType" AS "type" FROM "DataSecurityIssueFeed" feed
                 JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
                 WHERE issue."checkId" = 'access-not-logged'"#,
        )
        .await?;
    assert_eq!(texts(&told, "type"), ["AiProposalExpired"; 6]);

    // Grouped again, it stays as it is.
    group(&h).await?;
    assert_eq!(h.read(GROUPS).await?.len(), 3);
    Ok(())
}

/// Near the limit, a store that comes or goes leaves the group as it is: no issue leaves it, and
/// none is told anything.
#[tokio::test]
async fn a_group_stays_while_one_store_comes_and_goes() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "provider", "region")
           SELECT 1, '{project}', name, name, 'AWS S3 Bucket', 'aws', 'eu-west-1'
           FROM (VALUES ('acme-invoices'), ('acme-photos'), ('ledger'), ('payroll')) AS stores(name)"#,
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title",
               "severity", "status")
           SELECT 1, '{project}', "_id", "name", 'access-not-logged', 'access-not-logged', 'High', 'Open'
           FROM "DataStore" WHERE "name" LIKE 'acme-%'"#,
    ])
    .await?;
    group(&h).await?;
    let made = h.read(GROUPS).await?;
    assert_eq!(made.len(), 1, "{made:?}");
    assert_eq!(made[0]["groupKey"], "access-not-logged|aws|name:acme-*");
    assert_eq!(made[0]["openIssueCount"], 2);

    for change in [
        r#"UPDATE "DataStore" SET "isArchived" = true WHERE "name" = 'ledger'"#,
        r#"UPDATE "DataStore" SET "isArchived" = false WHERE "name" = 'ledger'"#,
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind", "provider", "region")
           VALUES (1, '{project}', 'acme-photos-2', 'acme-photos-2', 'AWS S3 Bucket', 'aws', 'eu-west-1')"#,
        r#"UPDATE "DataStore" SET "isArchived" = true WHERE "name" = 'acme-photos-2'"#,
    ] {
        h.run(&[change]).await?;
        group(&h).await?;
        assert_eq!(h.read(GROUPS).await?, made, "{change}");
    }
    let told = h
        .read(r#"SELECT "_id" FROM "DataSecurityIssueFeed""#)
        .await?;
    assert!(told.is_empty(), "{told:?}");

    // Once all of the names have the word, it goes.
    h.run(&[r#"UPDATE "DataStore" SET "isArchived" = true WHERE "name" IN ('ledger', 'payroll')"#])
        .await?;
    group(&h).await?;
    assert!(h.read(GROUPS).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn buckets_named_alike_in_their_cloud_are_one_group_whatever_people_call_them() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    h.run(&[
        r#"INSERT INTO "DataStore" ("version", "projectId", "name", "nameAtSource", "storeKey", "kind", "provider")
           VALUES (1, '{project}', 'Customer invoices', 'acme-exports-01', 'a', 'AWS S3 Bucket', 'aws'),
                  (1, '{project}', 'acme-exports-02', NULL, 'b', 'AWS S3 Bucket', 'aws'),
                  (1, '{project}', 'acme books', 'ledger', 'c', 'AWS S3 Bucket', 'aws'),
                  (1, '{project}', 'acme salaries', 'payroll', 'd', 'AWS S3 Bucket', 'aws')"#,
        r#"INSERT INTO "DataSecurityIssue" ("version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity", "status")
           SELECT 1, '{project}', "_id", "storeKey", 'public-read', 'Anyone can read it', 'High', 'Open'
           FROM "DataStore" WHERE "storeKey" IN ('a', 'b')"#,
    ])
    .await?;
    group(&h).await?;
    let groups = h.read(GROUPS).await?;
    assert_eq!(texts(&groups, "cause"), ["NamePattern"], "{groups:?}");
    assert_eq!(groups[0]["issueCount"], json!(2));
    Ok(())
}
