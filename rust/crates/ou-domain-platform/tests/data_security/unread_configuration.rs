//! An issue about who can reach a store stays open, and its alert with it, while the cloud
//! refuses OneUptime the calls that would tell: on AWS, Azure and Google Cloud, each read here
//! from a cloud on this machine.

use crate::cloud_responses::{make_gcp_sa_json, test_aws_keys};
use crate::support::{at, texts, Harness, TestResult};
use axum::http::{StatusCode, Uri};
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::cloud::runner::{read_connection, ConnectionReadOutcome};
use ou_domain_platform::data_security::evaluator::EvaluationResult;
use ou_domain_platform::state::PlatformConfig;
use parking_lot::Mutex;
use serde_json::{json, Value};
use std::sync::Arc;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;
use uuid::Uuid;

/// What the cloud answers.
#[derive(Debug, Clone, Copy)]
enum Answers {
    /// All it is asked: more can reach its stores than should.
    Everything,
    /// The same, but for these calls, which it refuses.
    AllBut(&'static [&'static str]),
    /// All it is asked: one identity is left that can reach them.
    Corrected,
}

impl Answers {
    fn refuses(self, call: &str) -> bool {
        matches!(self, Self::AllBut(calls) if calls.contains(&call))
    }

    fn is_corrected(self) -> bool {
        matches!(self, Self::Corrected)
    }
}

/// What a cloud answers a request to `uri` with, its body beside.
type Answer = fn(Answers, &Uri, &str) -> (StatusCode, String);

/// A cloud on this machine.
struct Cloud {
    clouds: Clouds,
    answers: Arc<Mutex<Answers>>,
    server: JoinHandle<()>,
}

impl Cloud {
    async fn start(answer: Answer) -> TestResult<Self> {
        let answers = Arc::new(Mutex::new(Answers::Everything));
        let current = Arc::clone(&answers);
        let app = axum::Router::new().fallback(move |uri: Uri, body: String| {
            let now = *current.lock();
            async move { answer(now, &uri, &body) }
        });
        let listener = TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self {
            clouds: Clouds::local(&base, test_aws_keys())?,
            answers,
            server,
        })
    }
}

impl Drop for Cloud {
    fn drop(&mut self) {
        self.server.abort();
    }
}

const POLICY_THAT_READS: &str = "arn:aws:iam::111122223333:policy/ReadExports";

/// A role whose policy reads the bucket, as IAM lists it.
fn role(name: &str, trusts: &Value, last_used: &str) -> String {
    let trust = json!({
        "Statement": [{ "Effect": "Allow", "Principal": trusts, "Action": "sts:AssumeRole" }]
    });
    format!(
        "<member><Arn>arn:aws:iam::111122223333:role/{name}</Arn><RoleName>{name}</RoleName><Path>/</Path>\
         <CreateDate>2024-01-01T00:00:00Z</CreateDate>\
         <RoleLastUsed><LastUsedDate>{last_used}</LastUsedDate></RoleLastUsed>\
         <AssumeRolePolicyDocument>{trust}</AssumeRolePolicyDocument>\
         <AttachedManagedPolicies><member><PolicyArn>{POLICY_THAT_READS}</PolicyArn></member></AttachedManagedPolicies></member>"
    )
}

/// The account's identities: 26 roles in use, and one that any account may take and nobody did.
fn identities(answers: Answers) -> String {
    const LAST_USED: &str = "2026-12-16T00:00:00Z";
    let ec2 = json!({ "Service": "ec2.amazonaws.com" });
    let mut roles = vec![role("app-1", &ec2, LAST_USED)];
    if !answers.is_corrected() {
        roles.extend((2..=26).map(|n| role(&format!("app-{n}"), &ec2, LAST_USED)));
        roles.push(role("partner", &json!({ "AWS": "*" }), ""));
    }
    let policy = json!({
        "Statement": [
            { "Effect": "Allow", "Action": "s3:GetObject", "Resource": "arn:aws:s3:::exports/*" }
        ]
    });
    format!(
        "<GetAccountAuthorizationDetailsResponse><GetAccountAuthorizationDetailsResult><IsTruncated>false</IsTruncated>\
         <RoleDetailList>{}</RoleDetailList>\
         <Policies><member><Arn>{POLICY_THAT_READS}</Arn><PolicyName>ReadExports</PolicyName><DefaultVersionId>v1</DefaultVersionId>\
         <PolicyVersionList><member><VersionId>v1</VersionId><IsDefaultVersion>true</IsDefaultVersion>\
         <Document>{policy}</Document></member></PolicyVersionList></member></Policies>\
         </GetAccountAuthorizationDetailsResult></GetAccountAuthorizationDetailsResponse>",
        roles.concat()
    )
}

/// An AWS account with a bucket, whose policy lets another account in, and a database, whose
/// snapshot is shared with that account and with everyone.
fn aws(answers: Answers, uri: &Uri, body: &str) -> (StatusCode, String) {
    const BUCKET_PARTS: [&str; 10] = [
        "policyStatus",
        "publicAccessBlock",
        "acl",
        "policy",
        "encryption",
        "versioning",
        "logging",
        "ownershipControls",
        "replication",
        "tagging",
    ];
    let asked: Vec<&str> = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .filter_map(|field| field.split('=').next())
        .collect();
    let call = if uri.path().starts_with("/aws/s3/") {
        BUCKET_PARTS
            .into_iter()
            .find(|part| asked.contains(part))
            .unwrap_or("ListBuckets")
    } else {
        body.split('&')
            .find_map(|field| field.strip_prefix("Action="))
            .unwrap_or_default()
    };
    if answers.refuses(call) {
        let refused = "<Error><Code>AccessDenied</Code><Message>Access Denied</Message></Error>";
        return (StatusCode::FORBIDDEN, refused.to_string());
    }
    let found = match call {
        "GetCallerIdentity" => {
            "<GetCallerIdentityResponse><GetCallerIdentityResult><Account>111122223333</Account></GetCallerIdentityResult></GetCallerIdentityResponse>"
                .to_string()
        }
        "GetAccountAuthorizationDetails" => identities(answers),
        "ListBuckets" => {
            "<ListAllMyBucketsResult><Buckets><Bucket><Name>exports</Name><BucketRegion>us-east-1</BucketRegion></Bucket></Buckets></ListAllMyBucketsResult>"
                .to_string()
        }
        "policyStatus" => {
            "<PolicyStatus><IsPublic>false</IsPublic></PolicyStatus>".to_string()
        }
        "policy" if !answers.is_corrected() => json!({
            "Statement": [{
                "Effect": "Allow",
                "Principal": { "AWS": "arn:aws:iam::999988887777:root" },
                "Action": "s3:GetObject",
                "Resource": "arn:aws:s3:::exports/*"
            }]
        })
        .to_string(),
        "acl" => {
            "<AccessControlPolicy><Owner><ID>owner</ID></Owner><AccessControlList/></AccessControlPolicy>"
                .to_string()
        }
        "DescribeDBInstances" => {
            "<DescribeDBInstancesResponse><DescribeDBInstancesResult><DBInstances><DBInstance>\
             <DBInstanceIdentifier>orders</DBInstanceIdentifier>\
             <DBInstanceArn>arn:aws:rds:us-east-1:111122223333:db:orders</DBInstanceArn>\
             <PubliclyAccessible>false</PubliclyAccessible><StorageEncrypted>true</StorageEncrypted>\
             <BackupRetentionPeriod>7</BackupRetentionPeriod><DeletionProtection>true</DeletionProtection>\
             </DBInstance></DBInstances></DescribeDBInstancesResult></DescribeDBInstancesResponse>"
                .to_string()
        }
        "DescribeDBSnapshots" => {
            "<DescribeDBSnapshotsResponse><DescribeDBSnapshotsResult><DBSnapshots><DBSnapshot>\
             <DBSnapshotIdentifier>orders-monday</DBSnapshotIdentifier>\
             <DBInstanceIdentifier>orders</DBInstanceIdentifier><Encrypted>true</Encrypted>\
             </DBSnapshot></DBSnapshots></DescribeDBSnapshotsResult></DescribeDBSnapshotsResponse>"
                .to_string()
        }
        "DescribeDBSnapshotAttributes" => {
            let shared = if answers.is_corrected() {
                ""
            } else {
                "<AttributeValue>all</AttributeValue><AttributeValue>999988887777</AttributeValue>"
            };
            format!(
                "<DescribeDBSnapshotAttributesResponse><DescribeDBSnapshotAttributesResult><DBSnapshotAttributesResult>\
                 <DBSnapshotAttributes><DBSnapshotAttribute><AttributeName>restore</AttributeName>\
                 <AttributeValues>{shared}</AttributeValues></DBSnapshotAttribute></DBSnapshotAttributes>\
                 </DBSnapshotAttributesResult></DescribeDBSnapshotAttributesResult></DescribeDBSnapshotAttributesResponse>"
            )
        }
        // It is not set, or there is none.
        _ => {
            let none = "<Error><Code>NoSuchPublicAccessBlockConfiguration</Code><Message>None</Message></Error>";
            return (StatusCode::NOT_FOUND, none.to_string());
        }
    };
    (StatusCode::OK, found)
}

const SUBSCRIPTION: &str = "99999999-8888-7777-6666-555555555555";

/// An Azure subscription with a storage account: a container of it is open to everyone, and its
/// roles let in 26 people and a group of another tenant.
fn azure(answers: Answers, uri: &Uri, _body: &str) -> (StatusCode, String) {
    let call = uri.path().rsplit('/').next().unwrap_or_default();
    if answers.refuses(call) {
        let refused =
            json!({ "error": { "code": "AuthorizationFailed", "message": "Not allowed." } });
        return (StatusCode::FORBIDDEN, refused.to_string());
    }
    let found = match call {
        "token" => json!({ "access_token": "token", "expires_in": 3600 }),
        "subscriptions" => json!({
            "value": [{ "subscriptionId": SUBSCRIPTION, "displayName": "Shop", "state": "Enabled" }]
        }),
        "resources" => json!({
            "data": [{
                "id": format!("/subscriptions/{SUBSCRIPTION}/resourceGroups/shop/providers/Microsoft.Storage/storageAccounts/exports"),
                "name": "exports",
                "type": "microsoft.storage/storageaccounts",
                "location": "eastus",
                "subscriptionId": SUBSCRIPTION,
                "tenantId": "11111111-2222-3333-4444-555555555555",
                "kind": "StorageV2",
                "skuName": "Standard_LRS",
                "publicNetworkAccess": "Enabled",
                "allowBlobPublicAccess": true,
                "allowSharedKeyAccess": true,
                "supportsHttpsTrafficOnly": true,
                "minimumTlsVersion": "TLS1_2",
                "networkAcls": { "defaultAction": "Allow" },
                "encryptionKeySource": "Microsoft.Storage",
                "blobEncryptionEnabled": true
            }]
        }),
        "containers" => {
            let open_to = if answers.is_corrected() {
                "None"
            } else {
                "Container"
            };
            json!({ "value": [{ "name": "reports", "properties": { "publicAccess": open_to } }] })
        }
        "roleAssignments" => {
            let mut principals = vec![("person-1".to_string(), "User")];
            if !answers.is_corrected() {
                principals.extend((2..=26).map(|n| (format!("person-{n}"), "User")));
                principals.push(("partners".to_string(), "ForeignGroup"));
            }
            let assignments: Vec<Value> = principals
                .into_iter()
                .map(|(principal, kind)| {
                    json!({
                        "properties": {
                            // Storage Blob Data Reader.
                            "roleDefinitionId": "/providers/Microsoft.Authorization/roleDefinitions/2a2b9908-6ea1-4ae2-8e65-a410df84e7d1",
                            "principalId": principal,
                            "principalType": kind,
                            "scope": format!("/subscriptions/{SUBSCRIPTION}")
                        }
                    })
                })
                .collect();
            json!({ "value": assignments })
        }
        _ => return (StatusCode::NOT_FOUND, "{}".to_string()),
    };
    (StatusCode::OK, found.to_string())
}

/// A project of Google Cloud with a bucket that lets in everyone, 26 people and a service account
/// of another project.
fn google_cloud(answers: Answers, uri: &Uri, _body: &str) -> (StatusCode, String) {
    const BUCKET: &str = "//storage.googleapis.com/exports";
    let call = uri
        .query()
        .unwrap_or_default()
        .split('&')
        .find_map(|field| field.strip_prefix("contentType="))
        .unwrap_or("token");
    if answers.refuses(call) {
        let refused = json!({
            "error": { "code": 403, "status": "PERMISSION_DENIED", "message": "Not allowed." }
        });
        return (StatusCode::FORBIDDEN, refused.to_string());
    }
    let found = match call {
        "token" => json!({ "access_token": "token", "expires_in": 3600 }),
        "IAM_POLICY" => {
            let mut members = vec!["user:person-1@example.com".to_string()];
            if !answers.is_corrected() {
                members.extend((2..=26).map(|n| format!("user:person-{n}@example.com")));
                members.extend([
                    "serviceAccount:etl@partner-prod.iam.gserviceaccount.com".to_string(),
                    "allUsers".to_string(),
                ]);
            }
            json!({
                "assets": [
                    {
                        "name": BUCKET,
                        "assetType": "storage.googleapis.com/Bucket",
                        "iamPolicy": {
                            "bindings": [{ "role": "roles/storage.objectViewer", "members": members }]
                        }
                    },
                    {
                        "name": "//cloudresourcemanager.googleapis.com/projects/shop-prod",
                        "assetType": "cloudresourcemanager.googleapis.com/Project",
                        "iamPolicy": { "bindings": [] }
                    }
                ]
            })
        }
        _ => json!({
            "assets": [{
                "name": BUCKET,
                "assetType": "storage.googleapis.com/Bucket",
                "resource": {
                    "location": "us-central1",
                    "data": {
                        "name": "exports",
                        "location": "US-CENTRAL1",
                        "locationType": "region",
                        "iamConfiguration": {
                            "publicAccessPrevention": "inherited",
                            "uniformBucketLevelAccess": { "enabled": true }
                        },
                        "versioning": { "enabled": true }
                    }
                }
            }]
        }),
    };
    (StatusCode::OK, found.to_string())
}

/// The issues about who can reach a store: the check, the issue's status, how it ended and the
/// state of its alert, with what the check saw.
const WHO_CAN_REACH_IT: &str = r#"SELECT issue."checkId" AS "check", issue."evidence",
        concat_ws(' ', issue."checkId", issue."status", issue."resolution", state."name") AS "issue"
    FROM "DataSecurityIssue" issue
    LEFT JOIN "Alert" alert ON alert."_id" = issue."alertId"
    LEFT JOIN "AlertState" state ON state."_id" = alert."currentAlertStateId"
    WHERE issue."checkId" IN ('many-readers', 'public-read', 'shared-with-external-accounts',
                              'snapshot-public', 'snapshot-shared-externally', 'unused-access')
    ORDER BY issue."checkId""#;

const GRANTS: &str = r#"SELECT "principal", "accessLevel", "grantedVia", "isUnused"
    FROM "DataStoreAccess" WHERE "deletedAt" IS NULL ORDER BY "dataStoreId", "accessKey""#;

/// What the issues' timelines say could not be read.
const NOT_CHECKED: &str = r#"SELECT issue."checkId" AS "check", feed."feedInfoInMarkdown" AS "line"
    FROM "DataSecurityIssueFeed" feed
    JOIN "DataSecurityIssue" issue ON issue."_id" = feed."dataSecurityIssueId"
    WHERE feed."dataSecurityIssueFeedEventType" = 'CouldNotBeChecked'
      AND issue."checkId" IN ('many-readers', 'public-read', 'shared-with-external-accounts',
                              'snapshot-public', 'snapshot-shared-externally', 'unused-access')
    ORDER BY issue."checkId""#;

/// A connection that is read once a day, and the stores it finds checked after.
struct Days<'a> {
    h: &'a Harness,
    cloud: &'a Cloud,
    connection: Uuid,
    day: i64,
}

impl<'a> Days<'a> {
    /// Connects `cloud`; a Critical issue is to raise an alert.
    async fn connect(
        h: &'a Harness,
        cloud: &'a Cloud,
        provider: &str,
        config: Value,
        secrets: Value,
    ) -> TestResult<Self> {
        let connection = Uuid::new_v4();
        let secrets = ou_crypto::encrypt(
            &secrets.to_string(),
            &PlatformConfig::default().encryption_secret,
        );
        h.run(&[
            &format!(
                r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "config", "secrets", "isEnabled")
                   VALUES ('{connection}', 1, '{{project}}', 'Cloud', '{provider}', '{config}', '{secrets}', true)"#
            ),
            r#"INSERT INTO "DataSecuritySetting" ("version", "projectId", "raiseAlertsForCriticalIssues")
               VALUES (1, '{project}', true)"#,
        ])
        .await?;
        Ok(Self {
            h,
            cloud,
            connection,
            day: 0,
        })
    }

    /// The next day's read of the connection, and the checks after it.
    async fn next_day(&mut self, answers: Answers) -> TestResult<EvaluationResult> {
        *self.cloud.answers.lock() = answers;
        let now = at("2026-12-17T08:00:00Z") + chrono::Duration::days(self.day);
        self.day += 1;
        let (deps, project) = (&self.h.deps, self.h.project);
        let clouds = &self.cloud.clouds;
        let read = read_connection(deps, clouds, project, self.connection, None, now).await?;
        assert!(
            matches!(read, ConnectionReadOutcome::Recorded { .. }),
            "{read:?}"
        );
        if self.day == 1 {
            // Card numbers in each: they hold Restricted data.
            self.h
                .run(&[
                    r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
                           "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
                       SELECT 1, "projectId", "_id", 'a', 'credit-card-number', 'cards.csv', 'High', 12,
                              '2026-12-17T07:00:00Z' FROM "DataStore""#,
                ])
                .await?;
        }
        self.h.evaluate(now).await
    }

    /// Reads the connection with every call answered, then with those of `refusals` refused, a
    /// day for each, and then corrected. The issues of `open` stay as they are while a call is
    /// refused, with the grants that were known, and each says once what could not be read:
    /// those lines are returned. The facts of `unread`, by store, say that they are not known.
    async fn follow(
        &mut self,
        open: &[&str],
        refusals: &[&'static [&'static str]],
        unread: &[(&str, &str)],
    ) -> TestResult<Vec<Value>> {
        let h = self.h;
        self.next_day(Answers::Everything).await?;
        let issues = h.read(WHO_CAN_REACH_IT).await?;
        assert_eq!(texts(&issues, "issue"), open);
        let grants = h.read(GRANTS).await?;
        for &refused in refusals {
            let checked = self.next_day(Answers::AllBut(refused)).await?;
            assert_eq!((checked.opened, checked.closed), (0, 0), "{refused:?}");
            assert_eq!(h.read(WHO_CAN_REACH_IT).await?, issues, "{refused:?}");
            assert_eq!(h.read(GRANTS).await?, grants, "{refused:?}");
        }
        for (store, fact) in unread {
            let sql = format!(r#"SELECT "posture" FROM "DataStore" WHERE "name" = '{store}'"#);
            let stores = h.read(&sql).await?;
            assert_eq!(
                stores[0]["posture"].get(*fact),
                Some(&Value::Null),
                "{fact} of {store}: {stores:?}"
            );
        }
        let lines = h.read(NOT_CHECKED).await?;
        assert_eq!(texts(&lines, "check"), texts(&issues, "check"));

        self.next_day(Answers::Corrected).await?;
        let resolved: Vec<String> = open
            .iter()
            .map(|issue| {
                issue
                    .replace("Open Identified", "Resolved CheckPassed Resolved")
                    .replace("Open", "Resolved CheckPassed")
            })
            .collect();
        assert_eq!(texts(&h.read(WHO_CAN_REACH_IT).await?, "issue"), resolved);
        assert_eq!(h.read(GRANTS).await?.len(), 1);
        Ok(lines)
    }
}

/// The line of `lines` that `check`'s issue says.
fn line_of<'a>(lines: &'a [Value], check: &str) -> &'a str {
    lines
        .iter()
        .find(|line| line["check"] == check)
        .and_then(|line| line["line"].as_str())
        .unwrap_or_default()
}

#[tokio::test]
async fn calls_aws_refuses_leave_the_issues_about_who_can_reach_a_store_open() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let cloud = Cloud::start(aws).await?;
    let config = json!({
        "authMethod": "aws-access-key", "regions": ["us-east-1"], "dataSecurity": "configuration"
    });
    let secrets = json!({ "accessKeyId": "KEY", "secretAccessKey": "SECRET" });
    let mut days = Days::connect(&h, &cloud, "aws", config, secrets).await?;
    let lines = days
        .follow(
            &[
                "many-readers Open",
                "public-read Open Identified",
                "shared-with-external-accounts Open",
                "snapshot-public Open Identified",
                "snapshot-shared-externally Open",
                "unused-access Open",
            ],
            &[
                // The bucket's own policy is still read: one of its readers is left.
                &[
                    "GetAccountAuthorizationDetails",
                    "DescribeDBSnapshotAttributes",
                ],
                &[
                    "GetAccountAuthorizationDetails",
                    "policy",
                    "DescribeDBSnapshots",
                ],
            ],
            &[
                ("exports", "publicRead"),
                ("exports", "publicWrite"),
                ("exports", "sharedWithExternal"),
                ("orders", "snapshotPublic"),
                ("orders", "snapshotSharedWith"),
            ],
        )
        .await?;
    for (check, call) in [
        ("public-read", "iam:GetAccountAuthorizationDetails"),
        ("many-readers", "iam:GetAccountAuthorizationDetails"),
        ("snapshot-public", "rds:DescribeDBSnapshotAttributes"),
        ("shared-with-external-accounts", "s3:GetBucketPolicy"),
    ] {
        let line = line_of(&lines, check);
        assert!(line.starts_with("OneUptime could not check this again"));
        assert!(line.contains(call), "{check}: {line}");
    }
    // The 26 roles in use, the one anybody may take, and the other account.
    let evidence = h
        .read(r#"SELECT "evidence" FROM "DataSecurityIssue" WHERE "checkId" = 'many-readers'"#)
        .await?;
    assert_eq!(texts(&evidence, "evidence"), ["28 identities can read it."]);
    Ok(())
}

#[tokio::test]
async fn calls_azure_refuses_leave_the_issues_about_who_can_reach_a_store_open() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let cloud = Cloud::start(azure).await?;
    let config = json!({
        "tenantId": "11111111-2222-3333-4444-555555555555",
        "clientId": "aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee",
        "subscriptionIds": [SUBSCRIPTION],
        "dataSecurity": "configuration"
    });
    let secrets = json!({ "clientSecret": "SECRET" });
    let mut days = Days::connect(&h, &cloud, "azure", config, secrets).await?;
    let lines = days
        .follow(
            &[
                "many-readers Open",
                "public-read Open Identified",
                "shared-with-external-accounts Open",
            ],
            &[&["roleAssignments"], &["roleAssignments", "containers"]],
            &[("exports", "publicRead"), ("exports", "sharedWithExternal")],
        )
        .await?;
    let line = line_of(&lines, "shared-with-external-accounts");
    assert!(line.contains("role assignments"), "{line}");
    Ok(())
}

#[tokio::test]
async fn calls_google_cloud_refuses_leave_the_issues_about_who_can_reach_a_store_open() -> TestResult
{
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let cloud = Cloud::start(google_cloud).await?;
    let config = json!({ "projectId": "shop-prod", "dataSecurity": "configuration" });
    let secrets = json!({ "serviceAccountJson": make_gcp_sa_json("shop-prod")? });
    let mut days = Days::connect(&h, &cloud, "gcp", config, secrets).await?;
    let lines = days
        .follow(
            &[
                "many-readers Open",
                "public-read Open Identified",
                "shared-with-external-accounts Open",
            ],
            &[&["IAM_POLICY"]],
            &[
                ("exports", "publicRead"),
                ("exports", "publicWrite"),
                ("exports", "sharedWithExternal"),
            ],
        )
        .await?;
    let line = line_of(&lines, "public-read");
    assert!(
        line.contains("Could not read who has access to it"),
        "{line}"
    );
    Ok(())
}
