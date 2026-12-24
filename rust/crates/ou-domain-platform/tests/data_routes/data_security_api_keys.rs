//! Data Security's answers to the project's API keys: a key reads what a person with its
//! permissions and labels reads, starts Scan Now and Check Now when it may change the stores,
//! and is told so where a person is needed. The guide's table of paths says which is which.

use crate::common::{api_key_holding, TestResult};
use crate::support::{refused, Caller, Platform};
use axum::http::StatusCode;
use ou_db_pg::UserPermission;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::Path;
use uuid::Uuid;

const TAKES_A_PERSON: &str =
    "This takes a signed-in person of the project, not an API key. Do it in the dashboard.";
const MAY_NOT: &str = "You do not have permission to do this in Data Security.";

/// A key of the project holding each of `grants`: a permission, and the labels it reaches only
/// records of (none: every record).
fn key_with(platform: &Platform, grants: &[(&str, &[String])]) -> Caller {
    let permissions = grants
        .iter()
        .map(|(name, labels)| UserPermission {
            label_ids: labels.to_vec(),
            ..UserPermission::allow(*name)
        })
        .collect();
    let id = Uuid::new_v4().to_string();
    api_key_holding(platform.project, &id, permissions, false)
}

/// A key of the project holding `permissions` on every record.
fn key_of(platform: &Platform, permissions: &[&str]) -> Caller {
    let grants: Vec<(&str, &[String])> = permissions
        .iter()
        .map(|name| (*name, &[] as &[String]))
        .collect();
    key_with(platform, &grants)
}

/// What a team labelled its own: a database with its store, a store OneUptime keeps, the metrics
/// with an email address in a metric's name, an issue and a security case about the store. The
/// other team has a store.
struct Records {
    label: String,
    database: Uuid,
    store: Uuid,
    declared: Uuid,
    finding: Uuid,
    issue: Uuid,
    case: Uuid,
    others_store: Uuid,
}

impl Records {
    async fn of(platform: &Platform) -> TestResult<Self> {
        let [label, others_label, metrics, status, priority] = [(); 5].map(|()| Uuid::new_v4());
        let records = Self {
            label: label.to_string(),
            database: Uuid::new_v4(),
            store: Uuid::new_v4(),
            declared: Uuid::new_v4(),
            finding: Uuid::new_v4(),
            issue: Uuid::new_v4(),
            case: Uuid::new_v4(),
            others_store: Uuid::new_v4(),
        };
        let Self {
            database,
            store,
            declared,
            finding,
            issue,
            case,
            others_store,
            ..
        } = &records;
        platform
            .run(&[
                &format!(
                    r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                       VALUES ('{label}', 1, '{{project}}', 'team-a', 'team-a', '#111111'),
                              ('{others_label}', 1, '{{project}}', 'team-b', 'team-b', '#222222')"#
                ),
                &format!(
                    r#"INSERT INTO "DatabaseServer" ("_id", "version", "projectId", "name",
                                                     "databaseIdentifier", "dbSystem", "slug")
                       VALUES ('{database}', 1, '{{project}}', 'orders-db', 'orders', 'postgresql',
                               'orders-db-{database}')"#
                ),
                &format!(
                    r#"INSERT INTO "DatabaseServerLabel" ("databaseServerId", "labelId")
                       VALUES ('{database}', '{label}')"#
                ),
                &format!(
                    r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                                "provider", "databaseServerId", "sensitivity", "exposure",
                                                "dataCategories", "dataTypeIds", "configurationReadAt",
                                                "contentScannedAt", "nextContentScanAt")
                       VALUES ('{store}', 1, '{{project}}', 'orders-a', 'a1', 'PostgreSQL', 'self-managed',
                               '{database}', 'Restricted', 'Public', '["Financial"]',
                               '["credit-card-number"]', now(), now(), now() + interval '1 day'),
                              ('{declared}', 1, '{{project}}', 'events-a', 'a2', 'Security Events', NULL,
                               NULL, 'Public', 'Unknown', NULL, NULL, NULL, NULL, NULL),
                              ('{metrics}', 1, '{{project}}', 'metrics-a', 'a3', 'Metrics', NULL,
                               NULL, 'Public', 'Unknown', NULL, NULL, NULL, now(), NULL),
                              ('{others_store}', 1, '{{project}}', 'orders-b', 'b1', 'PostgreSQL',
                               'self-managed', NULL, 'Restricted', 'Public', '["Health"]',
                               '["us-ssn"]', now(), now(), now() + interval '1 day')"#
                ),
                &format!(
                    r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId")
                       VALUES ('{store}', '{label}'), ('{declared}', '{label}'),
                              ('{metrics}', '{label}'), ('{others_store}', '{others_label}')"#
                ),
                &format!(
                    r#"INSERT INTO "DataStoreFinding" ("_id", "version", "projectId", "dataStoreId",
                                                       "findingKey", "location", "dataTypeId",
                                                       "matchCount", "lastSeenAt")
                       VALUES ('{finding}', 1, '{{project}}', '{metrics}', 'f1', 'name',
                               'email-address', 4, now())"#
                ),
                &format!(
                    r#"INSERT INTO "DataSecurityIssue" ("_id", "version", "projectId", "dataStoreId",
                                                        "issueKey", "checkId", "title", "severity",
                                                        "riskScore", "status", "firstDetectedAt")
                       VALUES ('{issue}', 1, '{{project}}', '{store}', 'i1', 'public-store',
                               'Anyone can read orders-a', 'High', 60, 'Open', now()),
                              ('{}', 1, '{{project}}', '{others_store}', 'i2', 'public-store',
                               'Anyone can read orders-b', 'High', 60, 'Open', now())"#,
                    Uuid::new_v4()
                ),
                &format!(
                    r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug",
                                                         "color", "order", "isNewStatus")
                       VALUES ('{status}', 1, '{{project}}', 'New', 'new', '#ef4444', 1, true)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug",
                                                           "color", "order", "isMediumPriority")
                       VALUES ('{priority}', 1, '{{project}}', 'Medium', 'medium', '#eab308', 3, true)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title",
                                                   "securityCaseStatusId", "securityCasePriorityId",
                                                   "entities")
                       VALUES ('{case}', 1, '{{project}}', 'orders-a is open to the internet',
                               '{status}', '{priority}',
                               '[{{"type": "Data Store", "value": "data-store:a1"}}]'::jsonb)"#
                ),
                &format!(
                    r#"INSERT INTO "SecurityCaseLabel" ("securityCaseId", "labelId")
                       VALUES ('{case}', '{label}')"#
                ),
            ])
            .await?;
        Ok(records)
    }

    /// The paths that only read, each with what it is asked.
    fn reads(&self) -> Vec<(String, Value)> {
        let database = json!({ "kind": "DatabaseServer", "id": self.database.to_string() });
        [
            ("/data-security/overview".to_string(), json!({})),
            ("/data-security/compliance".to_string(), json!({})),
            (
                "/data-security/resource-scope".to_string(),
                database.clone(),
            ),
            ("/data-security/resource-compliance".to_string(), database),
            ("/data-security/record-of-processing".to_string(), json!({})),
            (format!("/data-store/{}/declared", self.declared), json!({})),
            (
                format!("/data-store/{}/response-actions", self.store),
                json!({}),
            ),
            (
                format!("/data-store-finding/{}/drop-metric-impact", self.finding),
                json!({}),
            ),
            (
                format!("/data-security-issue/{}/analysis", self.issue),
                json!({}),
            ),
            (
                format!("/security-case/{}/exposure-assessment", self.case),
                json!({}),
            ),
        ]
        .into()
    }
}

/// The permissions that read everything of [`Records::reads`].
const READS_ALL: [&str; 3] = [
    "SecurityViewer",
    "DatabaseViewer",
    "CreateProjectMetricPipelineRule",
];

#[tokio::test]
async fn a_key_reads_what_a_person_with_its_permissions_and_labels_reads() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let records = Records::of(&platform).await?;
    // Of the four stores the Overview counts all but the one that OneUptime declares.
    for (labels, stores) in [(Vec::new(), 3), (vec![records.label.clone()], 2)] {
        let grants = READS_ALL.map(|name| (name, labels.as_slice()));
        let (person, _) = platform.member_with(&grants).await?;
        let key = key_with(&platform, &grants);
        for (path, body) in records.reads() {
            let (status, read) = platform.post_api(&key, &path, body.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{path} {labels:?}: {read}");
            let as_a_person = platform.post_api(&person, &path, body).await?;
            assert_eq!((status, read.clone()), as_a_person, "{path} {labels:?}");
            if !labels.is_empty() {
                let said = read.to_string();
                assert!(
                    !said.contains("orders-b"),
                    "{path} names another team's: {said}"
                );
            }
            if path == "/data-security/overview" {
                assert_eq!(read["storeCount"], stores, "{read}");
            }
        }
        // Another team's store is there for neither who is held to a label.
        let others = format!("/data-store/{}/response-actions", records.others_store);
        let told = platform.post_api(&key, &others, json!({})).await?;
        let expected = if labels.is_empty() {
            StatusCode::OK
        } else {
            StatusCode::BAD_REQUEST
        };
        assert_eq!(told.0, expected, "{}", told.1);
        assert_eq!(told, platform.post_api(&person, &others, json!({})).await?);
    }
    Ok(())
}

#[tokio::test]
async fn a_key_reads_with_the_permission_each_answer_takes() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let records = Records::of(&platform).await?;
    let keys = [
        // The permission, and the paths it opens of those that need more than reading the stores.
        (vec!["ReadDataStore", "ReadDatabaseServer"], ""),
        (vec!["ReadDataStore", "ReadDataSecurityIssue"], "/analysis"),
        (
            vec!["ReadDataStore", "ReadDataStoreFinding", "ReadSecurityCase"],
            "/exposure-assessment",
        ),
        (
            vec![
                "ReadDataStore",
                "ReadDataStoreFinding",
                "CreateProjectMetricPipelineRule",
            ],
            "/drop-metric-impact",
        ),
    ];
    for (permissions, opens) in &keys {
        let key = key_of(&platform, permissions);
        for (path, body) in records.reads() {
            let of_stores = ["/data-security/", "/data-store/"]
                .iter()
                .any(|start| path.starts_with(start));
            // A resource takes the permission to read the resource too.
            let is_open = if path.starts_with("/data-security/resource-") {
                permissions.contains(&"ReadDatabaseServer")
            } else {
                of_stores || (!opens.is_empty() && path.ends_with(opens))
            };
            let (status, answer) = platform.post_api(&key, &path, body).await?;
            assert_eq!(
                status == StatusCode::OK,
                is_open,
                "{permissions:?} {path}: {status} {answer}"
            );
        }
    }
    let nothing = key_of(&platform, &["ReadIncident"]);
    for (path, body) in records.reads() {
        assert_eq!(
            platform.post_api(&nothing, &path, body).await?,
            (StatusCode::UNPROCESSABLE_ENTITY, refused(MAY_NOT)),
            "{path}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn a_key_that_may_change_the_stores_starts_scan_now_and_check_now() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let records = Records::of(&platform).await?;
    let labels = [records.label.clone()];
    let changes = ["ReadDataStore", "EditDataStore"];
    let paths = |store: Uuid| {
        [
            (
                format!("/data-store/{store}/scan-now"),
                "DataSecurity:ScanStore",
            ),
            (
                format!("/data-store/{store}/check-now"),
                "DataSecurity:EvaluateProject",
            ),
        ]
    };
    for key in [
        key_of(&platform, &changes),
        key_with(&platform, &changes.map(|name| (name, labels.as_slice()))),
    ] {
        for (path, job) in paths(records.store) {
            let told = platform.post_api(&key, &path, json!({})).await?;
            assert_eq!(told, (StatusCode::OK, json!({})), "{path}");
            assert_eq!(platform.take_jobs(job).await?.len(), 1, "{path}");
        }
    }
    // Neither a key that only reads the stores, nor one held to another team's.
    let only_reads = key_of(&platform, &["SecurityViewer"]);
    let held = key_with(&platform, &changes.map(|name| (name, labels.as_slice())));
    for (key, store, told) in [
        (
            &only_reads,
            records.store,
            (StatusCode::UNPROCESSABLE_ENTITY, refused(MAY_NOT)),
        ),
        (
            &held,
            records.others_store,
            (StatusCode::BAD_REQUEST, refused("Data store not found.")),
        ),
    ] {
        for (path, job) in paths(store) {
            assert_eq!(
                platform.post_api(key, &path, json!({})).await?,
                told,
                "{path}"
            );
            assert!(platform.take_jobs(job).await?.is_empty(), "{path}");
        }
    }
    Ok(())
}

/// The guide's table of the paths worked out on request, in `language`: each path, and who can
/// call it in the guide's words.
fn paths_of_the_guide(language: &Path) -> TestResult<BTreeMap<String, String>> {
    let guide = std::fs::read_to_string(language.join("data-security/integrations.md"))?;
    Ok(guide
        .lines()
        .skip_while(|line| !line.starts_with("| `/data-security/overview`"))
        .take_while(|line| line.starts_with('|'))
        .filter_map(|line| {
            let path = line.split('`').nth(1)?;
            let who = line.trim_end().strip_suffix('|')?.rsplit('|').next()?;
            Some((path.to_string(), who.trim().to_string()))
        })
        .collect())
}

#[tokio::test]
async fn the_guide_says_which_paths_take_a_key_and_the_others_tell_it_that_they_take_a_person(
) -> TestResult {
    let content =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../packages/App/FeatureSet/Docs/Content");
    let english = paths_of_the_guide(&content.join("en"))?;
    let takes_a_key: BTreeMap<&str, bool> = english
        .iter()
        .map(|(path, who)| (path.as_str(), who == "A person or an API key"))
        .collect();
    let keys = takes_a_key.values().filter(|takes| **takes).count();
    assert_eq!((english.len(), keys), (25, 12), "{english:?}");

    // Every language says the same of the same paths.
    let mut languages = 0;
    for language in std::fs::read_dir(&content)? {
        let language = language?.path();
        if !language.join("data-security/integrations.md").exists() {
            continue;
        }
        let paths = paths_of_the_guide(&language)?;
        let with_a_key = &paths["/data-security/overview"];
        let of_a_person = &paths["/data-store/<id>/respond"];
        assert_ne!(with_a_key, of_a_person, "{}", language.display());
        let said: BTreeMap<&str, bool> = paths
            .iter()
            .map(|(path, who)| (path.as_str(), who == with_a_key))
            .collect();
        assert_eq!(said, takes_a_key, "{}", language.display());
        let others = paths.values().filter(|who| *who == of_a_person).count();
        assert_eq!(others, 25 - keys, "{}", language.display());
        languages += 1;
    }
    assert_eq!(languages, 17);

    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let key = key_of(&platform, &["ProjectOwner"]);
    for (path, takes_a_key) in takes_a_key {
        let path = path.replace("<id>", &Uuid::new_v4().to_string());
        let (status, answer) = platform.post_api(&key, &path, json!({})).await?;
        if takes_a_key {
            assert_ne!(status, StatusCode::UNPROCESSABLE_ENTITY, "{path}: {answer}");
        } else {
            assert_eq!(
                (status, answer),
                (StatusCode::UNPROCESSABLE_ENTITY, refused(TAKES_A_PERSON)),
                "{path}"
            );
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_key_is_not_told_that_it_may_do_what_takes_a_person() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let records = Records::of(&platform).await?;
    platform
        .run(&[r#"UPDATE "Project" SET "enableAi" = true WHERE "_id" = '{project}'"#])
        .await?;
    let path = format!("/security-case/{}/exposure-assessment", records.case);
    let person = platform.member("ProjectOwner").await?;
    for (caller, may) in [
        (person, true),
        (key_of(&platform, &["ProjectOwner"]), false),
    ] {
        let (status, read) = platform.post_api(&caller, &path, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(read["canChange"], json!(may), "{read}");
        assert_eq!(read["stores"][0]["name"], json!("orders-a"), "{read}");
        // Both may write the record's columns; a draft takes a person.
        let record = "/data-security/record-of-processing";
        let (status, read) = platform.post_api(&caller, record, json!({})).await?;
        assert_eq!(status, StatusCode::OK, "{read}");
        assert_eq!(
            (&read["canEdit"], &read["canDraft"]),
            (&json!(true), &json!(may)),
            "{read}"
        );
    }
    Ok(())
}
