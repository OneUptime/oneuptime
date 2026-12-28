//! A field in which passwords were found holds them until a scan reads the file or the table that it
//! is in without them. A scan that reads something else, or nothing, does not end the issue about
//! them (#20494).

use crate::given_names::{connect, Account};
use crate::opened_issues::harness;
use crate::support::{Harness, TestResult};
use chrono::Utc;
use ou_domain_platform::data_security::cloud::runner::read_connection;
use serde_json::{json, Value};

const PASSWORDS: &str = "name,password
Ann,sunflower 7
Bob,tulip 8
Cyd,Sommer!Regen
";

/// The same people, with their passwords hashed.
const HASHES: &str = "name,password
Ann,5f4dcc3b5aa765d61d8327deb882cf99
Bob,7c6a180b36896a0a8c02787eeafb0e4c
Cyd,6cb75f652a9b52798eb6cf2201057c73
";

/// The project's issue about passwords: its status, and what it says.
pub async fn about_passwords(h: &Harness) -> TestResult<Value> {
    let issue = r#"SELECT jsonb_build_array("status", "evidence") FROM "DataSecurityIssue"
                   WHERE "checkId" = 'plaintext-passwords'"#;
    Ok(sqlx::query_scalar(issue).fetch_one(&h.pool).await?)
}

#[tokio::test]
async fn an_issue_about_passwords_in_a_file_is_open_until_they_are_hashed() -> TestResult {
    let Some(h) = harness().await? else {
        return Ok(());
    };
    h.run(&[r#"DELETE FROM "DataStore""#]).await?;
    let account = Account::start(Some(PASSWORDS)).await?;
    let connection = connect(&h).await?;
    let clouds = &account.clouds;
    read_connection(&h.deps, clouds, h.project, connection, None, Utc::now()).await?;
    let store = sqlx::query_scalar(r#"SELECT "_id" FROM "DataStore""#)
        .fetch_one(&h.pool)
        .await?;
    let found = "Plain-text passwords in orders.csv › password.";

    // The second scan does not read the file, as it has not changed.
    for objects in [1, 0] {
        account.scan(&h, store).await?;
        h.evaluate(Utc::now()).await?;
        assert_eq!(about_passwords(&h).await?, json!(["Open", found]));
        let scan =
            r#"SELECT "objectsRead" FROM "DataSecurityScan" ORDER BY "createdAt" DESC LIMIT 1"#;
        assert_eq!(h.read(scan).await?, [json!({ "objectsRead": objects })]);
    }

    account.write(HASHES);
    account.scan(&h, store).await?;
    h.evaluate(Utc::now()).await?;
    assert_eq!(about_passwords(&h).await?[0], "Resolved");
    Ok(())
}
