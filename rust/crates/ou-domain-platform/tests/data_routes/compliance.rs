//! Compliance, on the project's page and on a resource's own pages (`/data-security/compliance`,
//! `/data-security/resource-scope` and `/data-security/resource-compliance`): every framework
//! scored over the stores in its scope, less what the resources they are on turned off, with why
//! and by whom - each resource named as the reader may see it.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The framework `name` of an answer's frameworks.
fn framework<'a>(answer: &'a Value, name: &str) -> Result<&'a Value, String> {
    answer["frameworks"]
        .as_array()
        .and_then(|frameworks| frameworks.iter().find(|item| item["framework"] == name))
        .ok_or_else(|| format!("no {name} in {answer}"))
}

/// The requirement `name` of a framework.
fn requirement<'a>(framework: &'a Value, name: &str) -> Result<&'a Value, String> {
    framework["requirements"]
        .as_array()
        .and_then(|requirements| requirements.iter().find(|item| item["requirement"] == name))
        .ok_or_else(|| format!("no {name} in {framework}"))
}

#[tokio::test]
async fn each_framework_is_scored_over_its_stores_less_what_their_resources_turned_off(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    // One who reads Data Security and the resources; one who reads Data Security alone.
    let reader = platform
        .member("SecurityViewer,KubernetesViewer,DatabaseViewer,CloudViewer")
        .await?;
    let security_only = platform.member("SecurityViewer").await?;
    let (cluster, database, bucket_resource) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (exports, cards, events, archived) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (person, pci_off, cc61_on_bucket, cc61_on_cluster) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            // A cluster, a database running on it, and a bucket.
            &format!(
                r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name",
                                                    "clusterIdentifier", "slug")
                   VALUES ('{cluster}', 1, '{{project}}', 'payments-cluster', 'payments',
                           'payments-cluster-{cluster}')"#
            ),
            &format!(
                r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name",
                                                 "databaseIdentifier", "dbSystem", "slug",
                                                 "kubernetesClusterId")
                   VALUES ('{database}', 1, '{{project}}', 'cards-db', 'cards', 'postgresql',
                           'cards-db-{database}', '{cluster}')"#
            ),
            &format!(
                r#"INSERT INTO "CloudResource" ("_id", "version", "projectId", "name",
                                                "resourceIdentifier", "slug")
                   VALUES ('{bucket_resource}', 1, '{{project}}', 'exports-bucket',
                           'arn:aws:s3:::exports', 'exports-bucket-{bucket_resource}')"#
            ),
            // The bucket's store, with emails; the database's, with card numbers; a store
            // OneUptime declares, which no check applies to; and an archived one.
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "provider", "dataTypeIds", "contentScannedAt",
                                            "cloudResourceId", "databaseServerId", "isArchived",
                                            "riskScore")
                   VALUES ('{exports}', 1, '{{project}}', 'exports', 'a', 'AWS S3 Bucket', 'aws',
                           '["email-address"]', now(), '{bucket_resource}', NULL, false, 50),
                          ('{cards}', 1, '{{project}}', 'cards', 'b', 'PostgreSQL', NULL,
                           '["credit-card-number"]', now(), NULL, '{database}', false, 80),
                          ('{events}', 1, '{{project}}', 'events', 'c', 'Security Events', NULL,
                           '["email-address"]', now(), NULL, NULL, false, 0),
                          ('{archived}', 1, '{{project}}', 'old', 'd', 'AWS S3 Bucket', 'aws',
                           '["email-address"]', now(), '{bucket_resource}', NULL, true, 90)"#
            ),
            // The bucket is public; the card database was, and is fixed.
            &format!(
                r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                                                    "issueKey", "checkId", "title", "severity",
                                                    "status")
                   VALUES ('{}', 1, '{{project}}', '{exports}', 'i1', 'public-read', 'Public',
                           'High', 'Open'),
                          ('{}', 1, '{{project}}', '{cards}', 'i2', 'public-read', 'Public',
                           'High', 'Resolved'),
                          ('{}', 1, '{{project}}', '{events}', 'i3', 'public-read', 'Public',
                           'High', 'Open')"#,
                Uuid::new_v4(),
                Uuid::new_v4(),
                Uuid::new_v4()
            ),
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{person}', 1, '{person}@example.com', 'Grace', '{person}')"#
            ),
            // PCI DSS is off on the cluster, with why and by whom; SOC 2's CC6.1 on the bucket
            // and on the cluster.
            &format!(
                r#"INSERT INTO "DataSecurityComplianceSetting" ("_id", "version", "projectId",
                       "resourceType", "resourceId", "framework", "requirement", "isEnabled",
                       "note", "turnedOffAt", "turnedOffByUserId", "updatedAt")
                   VALUES ('{pci_off}', 1, '{{project}}', 'KubernetesCluster', '{cluster}',
                           'PCI DSS', NULL, false, '  Card data is tokenized.  ',
                           '2026-12-01T10:00:00Z', '{person}', now() - interval '2 days'),
                          ('{cc61_on_bucket}', 1, '{{project}}', 'CloudResource',
                           '{bucket_resource}', 'SOC 2', 'CC6.1', false, NULL,
                           '2026-12-03T10:00:00Z', NULL, now() - interval '1 day'),
                          ('{cc61_on_cluster}', 1, '{{project}}', 'KubernetesCluster',
                           '{cluster}', 'SOC 2', 'CC6.1', false, 'Behind the mesh.',
                           '2026-12-02T10:00:00Z', NULL, now())"#
            ),
        ])
        .await?;

    // The project's page: every framework, in the catalog's order.
    let (status, compliance) = platform
        .post_api(&reader, "/data-security/compliance", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{compliance}");
    let names: Vec<&str> = compliance["frameworks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["framework"].as_str())
        .collect();
    assert_eq!(
        names,
        vec![
            "GDPR",
            "CCPA",
            "HIPAA",
            "PCI DSS",
            "SOC 2",
            "ISO 27001",
            "NIST CSF",
            "LGPD",
            "DPDP"
        ]
    );
    // GDPR covers both stores with personal data - not the declared one, nor the archived one -
    // and the public bucket fails its security of processing.
    let gdpr = framework(&compliance, "GDPR")?;
    assert_eq!(gdpr["fullName"], "EU General Data Protection Regulation");
    assert_eq!(gdpr["storesInScope"], 2);
    assert_eq!(gdpr["storesTurnedOff"], 0);
    let art32 = requirement(gdpr, "Art. 32")?;
    assert_eq!(art32["status"], "Failing");
    assert_eq!(art32["failingIssueCount"], 1);
    assert!(art32["checkIds"]
        .as_array()
        .is_some_and(|ids| ids.contains(&json!("public-read"))));
    // Records of processing are met by Data Security itself: both stores were read.
    assert_eq!(requirement(gdpr, "Art. 30")?["status"], "Passing");
    assert!(gdpr["score"].is_i64(), "{gdpr}");
    assert_eq!(gdpr["turnedOff"], json!([]));
    // PCI DSS is off on the cluster the card database runs on: no store is left in its scope.
    let pci = framework(&compliance, "PCI DSS")?;
    assert_eq!(pci["storesInScope"], 0);
    assert_eq!(pci["storesTurnedOff"], 1);
    assert_eq!(pci["score"], Value::Null);
    assert_eq!(requirement(pci, "7.2")?["status"], "Not evaluated");
    assert_eq!(
        pci["turnedOff"],
        json!([{
            "id": pci_off.to_string(),
            "resource": { "kind": "KubernetesCluster", "id": cluster.to_string(),
                          "name": "payments-cluster" },
            "requirement": null,
            "note": "Card data is tokenized.",
            "turnedOffAt": "2026-12-01T10:00:00.000Z",
            "turnedOffBy": "Grace",
        }])
    );
    // SOC 2's CC6.1 is off where both stores are: turned off, and out of the score; the latest
    // turned off is listed first.
    let soc2 = framework(&compliance, "SOC 2")?;
    assert_eq!(soc2["storesInScope"], 2);
    assert_eq!(requirement(soc2, "CC6.1")?["status"], "Turned off");
    let listed: Vec<&str> = soc2["turnedOff"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|item| item["id"].as_str())
        .collect();
    assert_eq!(
        listed,
        vec![cc61_on_bucket.to_string(), cc61_on_cluster.to_string()]
    );

    // One who may not read the cluster reads what it turned off, the cluster named by its kind
    // alone.
    let (status, compliance) = platform
        .post_api(&security_only, "/data-security/compliance", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{compliance}");
    assert_eq!(
        framework(&compliance, "PCI DSS")?["turnedOff"][0]["resource"],
        json!({ "kind": "KubernetesCluster", "id": cluster.to_string(), "name": "" })
    );

    // The database's pages show its store, whose compliance is set on the cluster it runs on.
    let (status, scope) = platform
        .post_api(
            &reader,
            "/data-security/resource-scope",
            json!({ "kind": "DatabaseServer", "id": format!(" {database} ") }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{scope}");
    assert_eq!(
        scope,
        json!({
            "kind": "DatabaseServer",
            "id": database.to_string(),
            "name": "cards-db",
            "dataStoreIds": [cards.to_string()],
            "ownedDataStoreIds": [],
            "complianceOwner": { "kind": "KubernetesCluster", "id": cluster.to_string(),
                                 "name": "payments-cluster" },
            "isTruncated": false,
        })
    );
    // The cluster's pages show the stores of the databases on it, and own their compliance.
    let (_, scope) = platform
        .post_api(
            &reader,
            "/data-security/resource-scope",
            json!({ "kind": "KubernetesCluster", "id": cluster.to_string() }),
        )
        .await?;
    assert_eq!(scope["dataStoreIds"], json!([cards.to_string()]));
    assert_eq!(scope["ownedDataStoreIds"], json!([cards.to_string()]));
    assert_eq!(scope["complianceOwner"], Value::Null);

    // The database's Compliance page: scored over its store, with what the cluster turned off.
    let (status, page) = platform
        .post_api(
            &reader,
            "/data-security/resource-compliance",
            json!({ "kind": "DatabaseServer", "id": database.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{page}");
    assert_eq!(page["name"], "cards-db");
    assert_eq!(page["storeCount"], 1);
    assert_eq!(page["complianceOwner"]["id"], cluster.to_string());
    let pci = framework(&page, "PCI DSS")?;
    assert_eq!(pci["isTurnedOff"], true);
    assert_eq!(pci["turnedOffRequirements"], json!([]));
    assert_eq!(pci["turnedOff"][0]["id"], pci_off.to_string());
    assert_eq!(pci["turnedOff"][0]["resource"]["name"], "payments-cluster");
    let soc2 = framework(&page, "SOC 2")?;
    assert_eq!(soc2["isTurnedOff"], false);
    assert_eq!(soc2["turnedOffRequirements"], json!(["CC6.1"]));
    assert_eq!(requirement(soc2, "CC6.1")?["status"], "Turned off");
    // Only what is set where its compliance is: not the bucket's.
    assert_eq!(
        soc2["turnedOff"].as_array().map(|items| items
            .iter()
            .map(|item| item["id"].clone())
            .collect::<Vec<_>>()),
        Some(vec![json!(cc61_on_cluster.to_string())])
    );
    // The bucket's own page: its store fails GDPR's Art. 32, and its own CC6.1 is off.
    let (_, page) = platform
        .post_api(
            &reader,
            "/data-security/resource-compliance",
            json!({ "kind": "CloudResource", "id": bucket_resource.to_string() }),
        )
        .await?;
    assert_eq!(page["storeCount"], 1);
    assert_eq!(page["complianceOwner"], Value::Null);
    assert_eq!(
        requirement(framework(&page, "GDPR")?, "Art. 32")?["failingIssueCount"],
        1
    );
    assert_eq!(
        framework(&page, "SOC 2")?["turnedOffRequirements"],
        json!(["CC6.1"])
    );

    // A resource that is not there, or not the reader's to read, is not found; a request that
    // names no kind, or no id, is refused in Node's words.
    let (status, answer) = platform
        .post_api(
            &reader,
            "/data-security/resource-compliance",
            json!({ "kind": "KubernetesCluster", "id": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::NOT_FOUND,
            refused("This resource could not be found.")
        )
    );
    let (status, answer) = platform
        .post_api(
            &reader,
            "/data-security/resource-scope",
            json!({ "kind": "Gossip", "id": cluster.to_string() }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Name the kind of resource: a Kubernetes cluster, a Docker or Podman host, a database, a cloud resource or a service.")
        )
    );
    let (status, answer) = platform
        .post_api(
            &reader,
            "/data-security/resource-scope",
            json!({ "kind": "KubernetesCluster", "id": "cluster-1" }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("A valid resource ID is required.")
        )
    );
    Ok(())
}

#[tokio::test]
async fn storage_limitation_is_not_evaluated_until_a_service_is_seen_using_a_store() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let admin = platform.member("ProjectAdmin").await?;
    platform
        .run(&[
            r#"INSERT INTO "DataStore" ("version", "projectId", "name", "storeKey", "kind",
                   "dataTypeIds", "contentScannedAt")
               VALUES (1, '{project}', 'orders', 'a', 'PostgreSQL', '["email-address"]', now())"#,
        ])
        .await?;
    // The store was read. The one check of this requirement needs to know when it was last used:
    // until then neither the score nor the audit evidence says that the requirement is met.
    for (last_use, status) in [("NULL", "Not evaluated"), ("now()", "Passing")] {
        platform
            .run(&[&format!(
                r#"UPDATE "DataStore" SET "lastActivityAt" = {last_use}"#
            )])
            .await?;
        let (code, compliance) = platform
            .post_api(&admin, "/data-security/compliance", json!({}))
            .await?;
        assert_eq!(code, StatusCode::OK, "{compliance}");
        let gdpr = framework(&compliance, "GDPR")?;
        assert_eq!(requirement(gdpr, "Art. 5(1)(e)")?["status"], status);
        assert_eq!(requirement(gdpr, "Art. 5(1)(c)")?["status"], "Passing");
        let (code, evidence) = platform
            .post_api(
                &admin,
                "/data-security/audit-evidence",
                json!({ "framework": "GDPR", "periodInDays": 90 }),
            )
            .await?;
        assert_eq!(code, StatusCode::OK, "{evidence}");
        let evidence = requirement(&evidence, "Art. 5(1)(e)")?;
        assert_eq!(evidence["status"], status);
        assert_eq!(
            evidence["summary"]
                .as_str()
                .map(|words| words.contains("pass on every store in scope")),
            Some(status == "Passing"),
            "{evidence}"
        );
    }
    Ok(())
}
