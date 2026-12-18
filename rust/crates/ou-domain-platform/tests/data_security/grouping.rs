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
