//! What Ask AI and an investigation read of Data Security: the stores, what is wrong with them
//! and who can reach them. Another project has a store of the same name, which nobody here is
//! told of.

use super::*;
use ou_ai::shared_tool_reads::{SharedRead, SharedToolReader, NOT_READ_HERE};
use ou_ai::ToolExecutionOutcome;
use ou_db_pg::server_products::ServerProducts;
use ou_domain_platform::data_security::ask_ai_reads::DataSecurityReads;

const CARDS: &str = "a0000000-0000-4000-8000-000000000001";
const CUSTOMERS: &str = "a0000000-0000-4000-8000-000000000002";
const IMAGES: &str = "a0000000-0000-4000-8000-000000000003";
const PEOPLE: &str = "a0000000-0000-4000-8000-000000000004";
const OLD_CARDS: &str = "a0000000-0000-4000-8000-000000000005";
const THEIR_CARDS: &str = "b0000000-0000-4000-8000-000000000001";
const OTHER_PROJECT: &str = "b0000000-0000-4000-8000-0000000000ff";
/// The project's own data type "Employee ID", and one that it deleted.
const EMPLOYEE_ID: &str = "c0000000-0000-4000-8000-000000000001";
const DELETED_TYPE: &str = "c0000000-0000-4000-8000-000000000002";
const PUBLIC_CARDS: &str = "d0000000-0000-4000-8000-000000000001";
const GROUP: &str = "e0000000-0000-4000-8000-000000000001";
const CASE: &str = "f0000000-0000-4000-8000-000000000001";

type Answered = Result<ToolExecutionOutcome, String>;

/// OneUptime itself in a run of its own, held to the project as the server holds it.
fn oneuptime(platform: &Platform) -> InteractionProps {
    InteractionProps {
        tenant_id: Some(platform.project.to_string()),
        ..InteractionProps::root()
    }
}

impl Asker {
    /// What `reads` answer `props`.
    async fn answered(
        &self,
        reads: &DataSecurityReads,
        props: &InteractionProps,
        tool_name: &str,
        call: &Value,
    ) -> TestResult<Answered> {
        let arguments = call.as_object().ok_or("a call is an object")?;
        Ok(reads
            .read(SharedRead {
                service: &self.service,
                pool: &self.pool,
                clickhouse: None,
                code_commits: None,
                project_id: self.project,
                props,
                reads_company_ai_chats: false,
                tool_name,
                arguments,
            })
            .await)
    }

    /// What this person is answered.
    async fn asks(&self, tool: &str, call: Value) -> TestResult<Answered> {
        self.answered(&DataSecurityReads::default(), &self.props, tool, &call)
            .await
    }

    /// What this person is told; an error when they are refused.
    async fn told(&self, tool: &str, call: Value) -> TestResult<String> {
        let outcome = self.asks(tool, call).await??;
        assert!(outcome.success, "{outcome:?}");
        Ok(outcome.text)
    }

    /// Why the call is wrong.
    async fn corrected(&self, tool: &str, call: Value) -> TestResult<Option<String>> {
        Ok(self.asks(tool, call).await?.err())
    }
}

/// The field `name` of each row of an answer that has it, in order.
fn fields<'a>(told: &'a str, name: &str) -> Vec<&'a str> {
    let name = format!("{name}=");
    told.lines()
        .filter_map(|line| line.strip_prefix("- "))
        .filter_map(|row| row.split(" | ").find_map(|field| field.strip_prefix(&name)))
        .collect()
}

async fn seed_stores(platform: &Platform) -> TestResult {
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{OTHER_PROJECT}', 1, 'Other', 'other')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityCustomDataType"
                       ("_id", "version", "projectId", "name", "category", "sensitivity", "deletedAt")
                   VALUES ('{EMPLOYEE_ID}', 1, '{{project}}', 'Employee ID', 'Employment', 'Confidential', NULL),
                          ('{DELETED_TYPE}', 1, '{{project}}', 'Badge number', 'Employment', 'Confidential', now()),
                          (gen_random_uuid(), 1, '{OTHER_PROJECT}', 'Loyalty number', 'Financial', 'Confidential', NULL)"#
            ),
            // The scans found the images Public and the people's files Restricted; somebody set
            // both to Internal.
            &format!(
                r#"INSERT INTO "DataStore"
                       ("_id", "version", "projectId", "name", "storeKey", "kind", "provider", "region",
                        "sensitivity", "sensitivityOverride", "dataTypeIds", "exposure", "riskScore", "isArchived")
                   VALUES
                   ('{CARDS}', 1, '{{project}}', 'card-exports', 's3:cards', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                    'Restricted', NULL, '["credit-card-number"]', 'Public', 95, false),
                   ('{CUSTOMERS}', 1, '{{project}}', 'customers', 'rds:customers', 'AWS RDS Instance', 'aws', 'eu-west-1',
                    'Confidential', '', '["email-address"]', 'Private', 40, false),
                   ('{IMAGES}', 1, '{{project}}', 'site-images', 'gcs:images', 'Google Cloud Storage Bucket', 'gcp', 'us',
                    'Public', 'Internal', '[]', 'Public', 10, false),
                   ('{PEOPLE}', 1, '{{project}}', 'hr-exports', 'azure:hr', 'Azure Storage Account', 'azure', 'westeurope',
                    'Restricted', 'Internal', '["custom:{EMPLOYEE_ID}", "custom:{DELETED_TYPE}"]', 'Unknown', 60, false),
                   ('{OLD_CARDS}', 1, '{{project}}', 'old-cards', 's3:old', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                    'Restricted', NULL, '["credit-card-number"]', 'Public', 97, true),
                   ('{THEIR_CARDS}', 1, '{OTHER_PROJECT}', 'card-exports', 's3:cards', 'AWS S3 Bucket', 'aws', 'eu-west-1',
                    'Restricted', NULL, '["credit-card-number"]', 'Public', 99, false)"#
            ),
        ])
        .await
}

#[tokio::test]
async fn the_stores_are_found_among_all_of_them_and_the_riskiest_come_first() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_stores(&platform).await?;
    let mut viewer = Asker::holding(&platform, &[("SecurityViewer", &[])]).await?;
    let tool = "query_data_stores";
    for props in [viewer.props.clone(), oneuptime(&platform)] {
        viewer.props = props;
        let ada = &viewer;
        let all = ada.told(tool, json!({})).await?;
        assert!(all.starts_with("Data stores - 4 found\n"), "{all}");
        assert_eq!(
            fields(&all, "name"),
            ["card-exports", "hr-exports", "customers", "site-images"]
        );
        // As a person set it, else as the scans found it.
        assert_eq!(
            fields(&all, "sensitivity"),
            ["Restricted", "Internal", "Confidential", "Internal"]
        );
        assert_eq!(
            fields(&all, "dataTypes"),
            [
                "Card number",
                "Employee ID, A deleted data type",
                "Email address"
            ]
        );
        assert!(!all.contains("custom:"), "{all}");

        for (call, called, names) in [
            (
                json!({ "sensitivity": "confidential" }),
                "Data stores (Confidential or above) - 2 found\n",
                vec!["card-exports", "customers"],
            ),
            (
                json!({ "sensitivity": "Restricted" }),
                "Data stores (Restricted or above) - 1 found\n",
                vec!["card-exports"],
            ),
            (
                json!({ "sensitivity": "Public" }),
                "Data stores (Public or above) - 4 found\n",
                vec!["card-exports", "hr-exports", "customers", "site-images"],
            ),
            (
                json!({ "dataType": "credit-card-number" }),
                "Data stores (holding Card number) - 1 found\n",
                vec!["card-exports"],
            ),
            (
                json!({ "dataType": "CARD NUMBER" }),
                "Data stores (holding Card number) - 1 found\n",
                vec!["card-exports"],
            ),
            (
                json!({ "dataType": "employee id" }),
                "Data stores (holding Employee ID) - 1 found\n",
                vec!["hr-exports"],
            ),
            (
                json!({ "dataType": format!("custom:{DELETED_TYPE}"), "sensitivity": "Internal" }),
                "Data stores (Internal or above, holding A deleted data type) - 1 found\n",
                vec!["hr-exports"],
            ),
            (
                json!({
                    "sensitivity": "Internal", "dataType": "Card number", "exposure": "public",
                    "provider": "AWS", "name": "CARD",
                }),
                "Data stores (Internal or above, holding Card number, Public, aws, named like \"CARD\") - 1 found\n",
                vec!["card-exports"],
            ),
            (
                json!({ "limit": 1, "skip": 1 }),
                "Data stores - 4 found\nShowing rows 2\u{2013}2 of 4 total. Pass skip to page further.\n",
                vec!["hr-exports"],
            ),
        ] {
            let told = ada.told(tool, call).await?;
            assert!(told.starts_with(called), "{told}");
            assert_eq!(fields(&told, "name"), names, "{told}");
        }

        for (call, why) in [
            (
                json!({ "sensitivity": "High" }),
                "sensitivity must be one of: Restricted, Confidential, Internal, Public.",
            ),
            (
                json!({ "exposure": "open" }),
                "exposure must be one of: Public, Other accounts, Internet reachable, Private, Unknown, Not checked yet, Can't be checked.",
            ),
            (
                json!({ "provider": "Hetzner" }),
                "provider must be one of: aws, azure, gcp, self-managed, oneuptime.",
            ),
            // The type of another project is none of this one's.
            (
                json!({ "dataType": "Loyalty number" }),
                "No data type you can read is called \"Loyalty number\". dataType takes a data type's id or name, such as credit-card-number or Email address.",
            ),
        ] {
            assert_eq!(ada.corrected(tool, call).await?.as_deref(), Some(why));
        }
    }

    // However many are riskier.
    platform
        .run(&[
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "riskScore")
               SELECT gen_random_uuid(), 1, '{project}'::uuid, 'bucket-' || n, 's3:' || n, 'AWS S3 Bucket', 99
                 FROM generate_series(1, 510) AS n"#,
        ])
        .await?;
    let cards = viewer
        .told(tool, json!({ "dataType": "Card number" }))
        .await?;
    assert_eq!(fields(&cards, "name"), ["card-exports"], "{cards}");
    // And however many data types a name may mean, as it does those that differ in white space.
    platform
        .run(&[
            r#"INSERT INTO "DataSecurityCustomDataType" ("_id", "version", "projectId", "name", "category", "sensitivity")
               SELECT gen_random_uuid(), 1, '{project}'::uuid, repeat(' ', n) || 'Employee ID', 'Employment', 'Confidential'
                 FROM generate_series(1, 40) AS n"#,
        ])
        .await?;
    let call = json!({ "dataType": "Employee ID", "sensitivity": "Internal" });
    let people = viewer.told(tool, call).await?;
    assert_eq!(fields(&people, "name"), ["hr-exports"], "{people}");
    let all = viewer.told(tool, json!({ "limit": 50 })).await?;
    assert!(
        all.starts_with("Data stores - 514 found\nShowing rows 1\u{2013}50 of 514 total."),
        "{all}"
    );
    Ok(())
}

#[tokio::test]
async fn whoever_asks_is_told_of_the_stores_they_may_open() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_stores(&platform).await?;
    let label = Uuid::new_v4().to_string();
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'people', 'people', '#111111')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{PEOPLE}', '{label}')"#
            ),
        ])
        .await?;
    let tool = "query_data_stores";
    let labels = [label];
    let held = Asker::holding(&platform, &[("SecurityViewer", &labels)]).await?;
    let told = held.told(tool, json!({})).await?;
    assert!(told.starts_with("Data stores - 1 found\n"), "{told}");
    assert_eq!(fields(&told, "name"), ["hr-exports"]);
    let not_theirs = "Data store not found, or you do not have access to it.";
    for store in [CARDS, THEIR_CARDS] {
        let why = held
            .corrected(tool, json!({ "dataStoreId": store }))
            .await?;
        assert_eq!(why.as_deref(), Some(not_theirs));
    }

    // Who may read stores and not the project's data types is told of each as one of its own.
    let stores_alone = Asker::holding(&platform, &[("ReadDataStore", &[])]).await?;
    let told = stores_alone.told(tool, json!({ "name": "hr" })).await?;
    assert_eq!(fields(&told, "dataTypes"), ["Custom data type"], "{told}");

    // Who may read none of it is refused, and so is everybody where the product is off.
    let member = Asker::holding(&platform, &[("ProjectMember", &[])]).await?;
    let refused = member.asks(tool, json!({})).await??;
    assert!(!refused.success, "{refused:?}");
    assert!(
        refused
            .text
            .starts_with("Refused: query_data_stores was not allowed for the current user."),
        "{refused:?}"
    );
    let owner = Asker::owner(&platform).await?;
    let products = ServerProducts::new(Arc::clone(&owner.service), "monitors", false);
    let reads = DataSecurityReads::of(products);
    for props in [owner.props.clone(), oneuptime(&platform)] {
        let off = owner.answered(&reads, &props, tool, &json!({})).await??;
        assert!(!off.success, "{off:?}");
        assert!(off.text.starts_with("Not done: "), "{off:?}");
        assert!(
            off.text.contains("is switched off on this server"),
            "{off:?}"
        );
    }
    assert_eq!(
        owner.corrected("query_teams", json!({})).await?.as_deref(),
        Some(NOT_READ_HERE)
    );
    Ok(())
}

async fn seed_one_store(platform: &Platform) -> TestResult {
    seed_stores(platform).await?;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStoreFinding"
                       ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "dataTypeName",
                        "location", "locationKind", "confidence", "matchCount", "valueCount", "maskedSamples",
                        "isSuppressed", "isAiSuggested")
                   VALUES
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'one', 'credit-card-number', 'Card number',
                    'exports/*/cards-*.csv', 'Object pattern', 'High', 412, 500, '["4111 **** **** 1111"]', false, false),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'two', 'custom:{DELETED_TYPE}', 'Badge number',
                    'exports/badges.csv', 'Object pattern', 'Low', 3, 500, NULL, false, true),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'three', 'email-address', 'Email address',
                    'exports/set-aside.csv', 'Object pattern', 'High', 900, 900, NULL, true, false)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreAccess"
                       ("_id", "version", "projectId", "dataStoreId", "accessKey", "principal", "principalName",
                        "accessLevel", "grantedVia", "isPublic", "isExternal")
                   VALUES
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'etl', 'arn:aws:iam::123456789012:role/etl', 'etl',
                    'Read', 'Bucket policy', false, false),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'etl-again', 'arn:aws:iam::123456789012:role/etl', 'etl',
                    'Read', 'Bucket policy', false, false),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'ops', 'arn:aws:iam::123456789012:role/ops', 'ops',
                    'Admin', 'Bucket policy', false, false),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'partner', 'arn:aws:iam::999999999999:root', 'partner',
                    'Read', 'Bucket policy', false, true),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'all', '*', 'Anyone on the internet',
                    'Read', 'Bucket policy', true, false),
                   (gen_random_uuid(), 1, '{{project}}', '{IMAGES}', 'etl', 'arn:aws:iam::123456789012:role/etl', 'etl',
                    'Write', 'Bucket policy', false, false),
                   (gen_random_uuid(), 1, '{{project}}', '{OLD_CARDS}', 'etl', 'arn:aws:iam::123456789012:role/etl', 'etl',
                    'Write', 'Bucket policy', false, false),
                   (gen_random_uuid(), 1, '{OTHER_PROJECT}', '{THEIR_CARDS}', 'etl', 'arn:aws:iam::123456789012:role/etl', 'etl',
                    'Admin', 'Bucket policy', false, false)"#
            ),
            r##"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('f0000000-0000-4000-8000-0000000000aa', 1, '{project}', 'New', 'new', '#111111', 1)"##,
            r##"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "order")
               VALUES ('f0000000-0000-4000-8000-0000000000bb', 1, '{project}', 'High', 'high', '#111111', 1)"##,
            &format!(
                r#"INSERT INTO "SecurityCase"
                       ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId")
                   VALUES ('{CASE}', 1, '{{project}}', 'Cards are public', 'f0000000-0000-4000-8000-0000000000aa',
                           'f0000000-0000-4000-8000-0000000000bb')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssueGroup"
                       ("_id", "version", "projectId", "groupKey", "checkId", "cause", "facts")
                   VALUES ('{GROUP}', 1, '{{project}}', 'public-read|module=static-site', 'public-read', 'Tags',
                           '{{"cause": "Tags", "checkId": "public-read", "tag": ["module", "static-site"],
                              "tagRole": "Module", "tags": [["module", "static-site"]]}}')"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityIssue"
                       ("_id", "version", "projectId", "dataStoreId", "issueKey", "checkId", "title", "severity",
                        "riskScore", "status", "evidence", "dataTypeIds", "securityCaseId", "dataSecurityIssueGroupId")
                   VALUES
                   ('{PUBLIC_CARDS}', 1, '{{project}}', '{CARDS}', 'one', 'public-read', 'Anyone can read the cards',
                    'Critical', 95, 'Open', 'The bucket policy grants s3:GetObject to *.', '["credit-card-number"]',
                    '{CASE}', '{GROUP}'),
                   (gen_random_uuid(), 1, '{{project}}', '{CARDS}', 'two', 'no-backups', 'No copy is kept',
                    'Medium', 40, 'Open', NULL, NULL, NULL, NULL),
                   (gen_random_uuid(), 1, '{{project}}', '{IMAGES}', 'three', 'public-read', 'Anyone can read the images',
                    'High', 60, 'Resolved', NULL, NULL, NULL, '{GROUP}'),
                   (gen_random_uuid(), 1, '{{project}}', '{CUSTOMERS}', 'four', 'no-backups', 'No copy of the customers',
                    'High', 70, 'Accepted', NULL, NULL, NULL, NULL),
                   (gen_random_uuid(), 1, '{{project}}', '{CUSTOMERS}', 'five', 'not-encrypted-at-rest', 'Not encrypted',
                    'Low', 20, 'Not an issue', NULL, NULL, NULL, NULL),
                   (gen_random_uuid(), 1, '{OTHER_PROJECT}', '{THEIR_CARDS}', 'one', 'public-read', 'Theirs',
                    'Critical', 99, 'Open', NULL, NULL, NULL, NULL)"#
            ),
        ])
        .await
}

#[tokio::test]
async fn one_store_is_told_with_what_is_in_it_who_reaches_it_and_what_is_wrong() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_one_store(&platform).await?;
    let tool = "query_data_stores";
    let mut viewer = Asker::holding(&platform, &[("SecurityViewer", &[])]).await?;
    for props in [viewer.props.clone(), oneuptime(&platform)] {
        viewer.props = props;
        let one = viewer.asks(tool, json!({ "dataStoreId": CARDS })).await??;
        let told = &one.text;
        assert!(told.starts_with("Data store card-exports\n- "), "{told}");
        for part in [
            "\n\nWhat was found (2):\n- dataType=Card number | location=exports/*/cards-*.csv | ",
            "matches=412 | ofValuesSampled=500",
            "\n- dataType=Badge number | ",
            "suggestedByOneUptimeAi=true",
            "\n\nWho can reach it (5):\n- principal=Anyone on the internet | ",
            "\n\nOpen issues (2):\n- ",
        ] {
            assert!(told.contains(part), "no {part:?} in {told}");
        }
        // What was set aside is left out, and never a sample of what was found.
        assert!(!told.contains("set-aside"), "{told}");
        assert!(!told.contains("1111"), "{told}");
        // The widest open first, and then who may do the most.
        assert_eq!(
            fields(told, "principal"),
            ["Anyone on the internet", "partner", "ops", "etl", "etl"]
        );
        assert_eq!(
            fields(told, "title"),
            ["Anyone can read the cards", "No copy is kept"]
        );
        assert_eq!(one.row_count, Some(1));
        assert_eq!(
            one.details.and_then(|details| details.target),
            Some(json!({ "type": "DataStoreView", "params": { "dataStoreId": CARDS } }))
        );
        for (store, why) in [
            (
                THEIR_CARDS,
                "Data store not found, or you do not have access to it.",
            ),
            (
                "card-exports",
                "dataStoreId must be a data store's ID: list stores with query_data_stores first.",
            ),
        ] {
            let corrected = viewer
                .corrected(tool, json!({ "dataStoreId": store }))
                .await?;
            assert_eq!(corrected.as_deref(), Some(why));
        }
    }

    // Who may read stores alone is told what they may not read, and the store all the same.
    let stores_alone = Asker::holding(&platform, &[("ReadDataStore", &[])]).await?;
    let told = stores_alone
        .told(tool, json!({ "dataStoreId": CARDS }))
        .await?;
    assert!(told.contains("name=card-exports"), "{told}");
    for part in ["What was found", "Who can reach it", "Open issues"] {
        let left_out = format!("\n\n{part}: not readable with your permissions.");
        assert!(told.contains(&left_out), "{told}");
    }

    // What was found is read to its end.
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreFinding"
                   ("_id", "version", "projectId", "dataStoreId", "findingKey", "dataTypeId", "location", "matchCount")
               SELECT gen_random_uuid(), 1, '{{project}}'::uuid, '{CARDS}'::uuid, 'more-' || n, 'email-address',
                      'exports/more-' || n, 1
                 FROM generate_series(1, 25) AS n"#
        )])
        .await?;
    let first = viewer.told(tool, json!({ "dataStoreId": CARDS })).await?;
    let heading = "What was found (1\u{2013}25 of 27; pass skip to read further):";
    assert!(first.contains(heading), "{first}");
    let last = viewer
        .told(tool, json!({ "dataStoreId": CARDS, "skip": 25 }))
        .await?;
    assert_eq!(fields(&last, "location").len(), 2, "{last}");
    Ok(())
}

#[tokio::test]
async fn the_issues_are_told_by_where_they_stand_and_one_with_its_fix() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_one_store(&platform).await?;
    let tool = "query_data_security_issues";
    let mut viewer = Asker::holding(&platform, &[("SecurityViewer", &[])]).await?;
    for props in [viewer.props.clone(), oneuptime(&platform)] {
        viewer.props = props;
        for (call, called, titles) in [
            (
                json!({}),
                "Data security issues (open) - 2 found\n",
                vec!["Anyone can read the cards", "No copy is kept"],
            ),
            (
                json!({ "status": "accepted" }),
                "Data security issues (accepted) - 1 found\n",
                vec!["No copy of the customers"],
            ),
            (
                json!({ "status": "resolved" }),
                "Data security issues (resolved) - 1 found\n",
                vec!["Anyone can read the images"],
            ),
            (
                json!({ "status": "not-an-issue" }),
                "Data security issues (not-an-issue) - 1 found\n",
                vec!["Not encrypted"],
            ),
            (
                json!({ "status": "all", "severity": "high" }),
                "Data security issues (all, High) - 2 found\n",
                vec!["No copy of the customers", "Anyone can read the images"],
            ),
            (
                json!({ "status": "all", "checkId": "no-backups", "dataStoreId": CARDS }),
                "Data security issues (all) - 1 found\n",
                vec!["No copy is kept"],
            ),
            (
                json!({ "status": "all", "limit": 1, "skip": 4 }),
                "Data security issues (all) - 5 found\nShowing rows 5\u{2013}5 of 5 total.",
                vec!["Not encrypted"],
            ),
            // None of a store that is there, and of a check that is made.
            (
                json!({ "checkId": "not-encrypted-at-rest", "dataStoreId": CARDS }),
                "Data security issues (open) - 0 found\n",
                vec![],
            ),
        ] {
            let told = viewer.told(tool, call).await?;
            assert!(told.starts_with(called), "{told}");
            assert_eq!(fields(&told, "title"), titles, "{told}");
        }
        // The issues that one mistake made say so.
        let open = viewer.told(tool, json!({})).await?;
        assert!(
            open.contains(
                "issueGroup=the static-site module | issueGroupIssues=2 | issueGroupOpen=1 | issueGroupFixed=1"
            ),
            "{open}"
        );
        assert_eq!(fields(&open, "store"), ["card-exports", "card-exports"]);

        for (call, why) in [
            (
                json!({ "status": "closed" }),
                "status must be one of: open, accepted, resolved, not-an-issue, all.",
            ),
            (
                json!({ "severity": "Urgent" }),
                "severity must be one of: Critical, High, Medium, Low.",
            ),
            (
                json!({ "dataStoreId": "x" }),
                "dataStoreId must be a data store's ID: list stores with query_data_stores first.",
            ),
            (
                json!({ "dataSecurityIssueId": "x" }),
                "dataSecurityIssueId must be an issue's ID: list issues with query_data_security_issues first.",
            ),
            (
                json!({ "dataSecurityIssueId": CASE }),
                "Data security issue not found, or you do not have access to it.",
            ),
            (
                json!({ "dataStoreId": THEIR_CARDS }),
                "Data store not found, or you do not have access to it.",
            ),
            (
                json!({ "checkId": "s3-public-read" }),
                "No check is called \"s3-public-read\". checkId takes a check's id, such as public-read or not-encrypted-at-rest.",
            ),
        ] {
            assert_eq!(viewer.corrected(tool, call).await?.as_deref(), Some(why));
        }

        let one = viewer
            .asks(tool, json!({ "dataSecurityIssueId": PUBLIC_CARDS }))
            .await??;
        let told = &one.text;
        assert!(
            told.starts_with("Data security issue: Anyone can read the cards\n- "),
            "{told}"
        );
        for part in [
            "evidence=The bucket policy grants s3:GetObject to *.",
            "whyItMatters=Public stores are found by automated scanners",
            "fixSteps=1. Open the bucket in the S3 console and choose Permissions. 2. ",
            "fixCli=aws s3api put-public-access-block --bucket card-exports",
            "fixTerraform=",
            "region=eu-west-1",
            "storeSensitivity=Restricted",
            "exposure=Public",
            "dataTypes=Card number",
            "issueGroup=the static-site module",
        ] {
            assert!(told.contains(part), "no {part:?} in {told}");
        }
        assert!(told.contains(&format!("securityCaseId={CASE}")), "{told}");
        assert!(!told.contains("{name}"), "{told}");
        assert_eq!(
            one.details.and_then(|details| details.target),
            Some(json!({
                "type": "DataSecurityIssueView",
                "params": { "dataSecurityIssueId": PUBLIC_CARDS },
            }))
        );
    }

    // People may call a store something else than its cloud does: the fix names the cloud's.
    platform
        .run(&[&format!(
            r#"UPDATE "DataStore" SET "providerResourceId" = 'arn:aws:s3:::acme-cards-7f3a'
               WHERE "_id" = '{CARDS}'"#
        )])
        .await?;
    let told = viewer
        .told(tool, json!({ "dataSecurityIssueId": PUBLIC_CARDS }))
        .await?;
    assert!(
        told.contains("fixCli=aws s3api put-public-access-block --bucket acme-cards-7f3a "),
        "{told}"
    );
    assert_eq!(fields(&told, "store"), ["card-exports"], "{told}");

    // Who may read issues and not stores reads the issue, and is told what is left out: never
    // that the store is Public.
    let issues_alone = Asker::holding(&platform, &[("ReadDataSecurityIssue", &[])]).await?;
    let told = issues_alone
        .told(tool, json!({ "dataSecurityIssueId": PUBLIC_CARDS }))
        .await?;
    assert!(
        told.contains(
            "Left out, because this reader has no permission to read them: the store's region, sensitivity and exposure.\n"
        ),
        "{told}"
    );
    assert_eq!(fields(&told, "store"), ["card-exports"], "{told}");
    for hidden in ["storeSensitivity", "exposure", "region"] {
        assert!(fields(&told, hidden).is_empty(), "{told}");
    }
    Ok(())
}

#[tokio::test]
async fn who_reaches_a_store_and_what_a_leaked_key_reaches_are_told_whole() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_one_store(&platform).await?;
    let tool = "query_data_store_access";
    let mut viewer = Asker::holding(&platform, &[("SecurityViewer", &[])]).await?;
    for props in [viewer.props.clone(), oneuptime(&platform)] {
        viewer.props = props;
        let everybody = viewer.told(tool, json!({ "dataStoreId": CARDS })).await?;
        assert!(
            everybody.starts_with("Who can reach the data store - 5 found\n"),
            "{everybody}"
        );
        assert_eq!(
            fields(&everybody, "principal"),
            ["Anyone on the internet", "partner", "ops", "etl", "etl"]
        );
        assert_eq!(
            fields(&everybody, "public"),
            ["true", "false", "false", "false", "false"]
        );
        let third = viewer
            .told(tool, json!({ "dataStoreId": CARDS, "limit": 1, "skip": 2 }))
            .await?;
        assert!(
            third.starts_with("Who can reach the data store - 5 found\nShowing rows 3\u{2013}3"),
            "{third}"
        );
        assert_eq!(fields(&third, "principal"), ["ops"]);
        let external = viewer
            .told(tool, json!({ "dataStoreId": CARDS, "externalOnly": true }))
            .await?;
        assert_eq!(fields(&external, "principal"), ["partner"], "{external}");
        let nobody = viewer.told(tool, json!({ "dataStoreId": PEOPLE })).await?;
        assert!(
            nobody.starts_with("Who can reach the data store - 0 found\n"),
            "{nobody}"
        );

        // By a part of its id or of its name: every store once, the most sensitive first.
        for principal in ["role/ETL", "etl"] {
            let reached = viewer.told(tool, json!({ "principal": principal })).await?;
            let called = format!("Data stores \"{principal}\" can reach - 2 found\n");
            assert!(reached.starts_with(&called), "{reached}");
            assert_eq!(fields(&reached, "store"), ["card-exports", "site-images"]);
            assert_eq!(fields(&reached, "level"), ["Read", "Write"]);
            assert_eq!(fields(&reached, "dataTypes"), ["Card number"]);
            assert!(
                reached.ends_with(
                    "\n\nLeft out: 1 more, into stores that are archived or that you may not open."
                ),
                "{reached}"
            );
        }
        let unknown = viewer
            .told(tool, json!({ "principal": "nobody-by-this-name" }))
            .await?;
        assert!(unknown.contains(" can reach - 0 found\n"), "{unknown}");

        let exactly_one = "Pass exactly one of dataStoreId (who can reach a store) and principal (what one principal can reach).";
        for (call, why) in [
            (json!({}), exactly_one),
            (
                json!({ "dataStoreId": CARDS, "principal": "etl" }),
                exactly_one,
            ),
            (
                json!({ "dataStoreId": THEIR_CARDS }),
                "Data store not found, or you do not have access to it.",
            ),
        ] {
            assert_eq!(viewer.corrected(tool, call).await?.as_deref(), Some(why));
        }
    }
    Ok(())
}

/// What stands under an answer: what its source says, in English and in the words the Dashboard
/// says in the reader's language, and what is shown.
async fn shown(
    asker: &Asker,
    tool: &str,
    call: Value,
) -> TestResult<(String, Option<Value>, Option<Value>)> {
    let source = asker.asks(tool, call).await??.details.ok_or("no source")?;
    Ok((source.label, source.words, source.widget))
}

/// `#16994`: a list is shown as a table that opens its page, and every source says what was read
/// in the reader's language: the names of stores, clouds and roles are data, the rest is words.
#[tokio::test]
async fn what_was_read_is_shown_in_a_table_and_said_in_the_readers_words() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    seed_one_store(&platform).await?;
    let viewer = Asker::holding(&platform, &[("SecurityViewer", &[])]).await?;

    let call = json!({
        "sensitivity": "Internal", "dataType": "Card number", "exposure": "Public",
        "provider": "aws", "name": "card",
    });
    let (label, words, table) = shown(&viewer, "query_data_stores", call).await?;
    assert_eq!(
        label,
        "Data stores (Internal or above, holding Card number, Public, aws, named like \"card\") - 1 found"
    );
    let filters = json!([
        { "template": "{{sensitivity}} or above", "values": { "sensitivity": { "term": "Internal" } } },
        { "template": "holding {{dataType}}", "values": { "dataType": "Card number" } },
        { "template": "{{name}}", "values": { "name": { "term": "Public" } } },
        { "template": "{{name}}", "values": { "name": "aws" } },
        { "template": "named like \"{{name}}\"", "values": { "name": "card" } },
    ]);
    assert_eq!(
        words,
        Some(json!({
            "template": "Data stores ({{filters}}) - {{count}} found",
            "values": { "filters": { "list": filters }, "count": { "figure": 1 } },
        }))
    );
    assert_eq!(
        table,
        Some(json!({
            "id": "", "type": "Table", "title": "Data stores (1)",
            "data": {
                "columns": [
                    { "key": "name", "title": "Store", "type": "text" },
                    { "key": "kind", "title": "Kind", "type": "text" },
                    { "key": "sensitivity", "title": "Sensitivity", "type": "text" },
                    { "key": "exposure", "title": "Exposure", "type": "text" },
                    { "key": "openIssues", "title": "Open issues", "type": "number" },
                    { "key": "riskScore", "title": "Risk", "type": "number" },
                ],
                "rows": [{
                    "name": "card-exports", "kind": "AWS S3 Bucket", "sensitivity": "Restricted",
                    "exposure": "Public", "openIssues": 0, "riskScore": 95,
                }],
                "tableWords": {
                    "title": {
                        "template": "Data stores ({{count}})",
                        "values": { "count": { "figure": 1 } },
                    },
                    // A cloud's kind of store is a product's name.
                    "cells": [{
                        "sensitivity": { "term": "Restricted" }, "exposure": { "term": "Public" },
                    }],
                },
                "link": { "type": "DataStores" },
            },
        }))
    );

    // An open issue's status is not what an Open button does.
    let call = json!({ "severity": "Critical" });
    let (label, words, table) = shown(&viewer, "query_data_security_issues", call).await?;
    assert_eq!(label, "Data security issues (open, Critical) - 1 found");
    assert_eq!(
        words,
        Some(json!({
            "template": "Data security issues (open, {{severity}}) - {{count}} found",
            "values": { "severity": { "term": "Critical" }, "count": { "figure": 1 } },
        }))
    );
    let table = table.ok_or("the issues")?;
    assert_eq!(table["title"], "Data security issues (1)");
    assert_eq!(
        table["data"]["rows"],
        json!([{
            "title": "Anyone can read the cards", "store": "card-exports", "severity": "Critical",
            "riskScore": 95, "status": "Open",
        }])
    );
    assert_eq!(
        table["data"]["tableWords"]["cells"],
        json!([{ "severity": { "term": "Critical" }, "status": { "term": "Open (status)" } }])
    );
    assert_eq!(table["data"]["link"]["type"], "DataSecurityIssues");

    let call = json!({ "principal": "role/etl" });
    let (label, words, table) = shown(&viewer, "query_data_store_access", call).await?;
    assert_eq!(label, "Data stores \"role/etl\" can reach - 2 found");
    let values = json!({ "principal": "role/etl", "count": { "figure": 2 } });
    assert_eq!(words.map(|words| words["values"].clone()), Some(values));
    let table = table.ok_or("what a role reaches")?;
    assert_eq!(table["title"], "What \"role/etl\" can reach (2)");
    assert_eq!(
        table["data"]["rows"],
        json!([
            {
                "store": "card-exports", "sensitivity": "Restricted", "level": "Read",
                "grantedVia": "Bucket policy", "principal": "etl",
            },
            {
                "store": "site-images", "sensitivity": "Internal", "level": "Write",
                "grantedVia": "Bucket policy", "principal": "etl",
            },
        ])
    );
    assert_eq!(
        table["data"]["tableWords"]["cells"],
        json!([
            { "sensitivity": { "term": "Restricted" }, "level": { "term": "Read" } },
            { "sensitivity": { "term": "Internal" }, "level": { "term": "Write" } },
        ])
    );
    assert_eq!(table["data"]["link"]["type"], "DataSecurityAccess");

    for (tool, call, label, template) in [
        (
            "query_data_stores",
            json!({ "dataStoreId": CARDS }),
            "Data store card-exports",
            "Data store {{name}}",
        ),
        (
            "query_data_security_issues",
            json!({ "dataSecurityIssueId": PUBLIC_CARDS }),
            "Data security issue: Anyone can read the cards",
            "Data security issue: {{title}}",
        ),
        (
            "query_data_store_access",
            json!({ "dataStoreId": CARDS }),
            "Who can reach the data store - 5 found",
            "Who can reach the data store - {{count}} found",
        ),
        // Nothing to show.
        (
            "query_data_store_access",
            json!({ "principal": "nobody-by-this-name" }),
            "Data stores \"nobody-by-this-name\" can reach - 0 found",
            "Data stores \"{{principal}}\" can reach - {{count}} found",
        ),
    ] {
        let (called, words, table) = shown(&viewer, tool, call).await?;
        assert_eq!(called, label);
        let words = words.ok_or("in the reader's words")?;
        assert_eq!(words["template"], template);
        assert_eq!(table, None, "{label}");
    }
    Ok(())
}
