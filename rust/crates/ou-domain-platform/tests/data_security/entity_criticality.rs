//! What Data Security writes on Entity Criticality, against a real PostgreSQL: the stores it
//! finds sensitive, each for as long as it is, and never over what somebody else wrote.

use crate::support::{at, Harness, TestResult};
use ou_db_pg::{find_table, InteractionProps};
use ou_domain_platform::data_security::evaluator::evaluate_project;
use ou_domain_platform::data_security::schedules::evaluation_projects;
use serde_json::{json, Value};
use uuid::Uuid;

/// When the project is judged first, a day after its stores were scanned.
const JUDGED: &str = "2026-12-17T08:00:00Z";
/// Every entry, with what would show a write of it.
const ROWS: &str = r#"SELECT "_id", "value", "entityType", "criticality", "description", "version", "updatedAt"
    FROM "SecurityEntityCriticality" WHERE "deletedAt" IS NULL ORDER BY "value""#;

/// The project's store `key`, which a person says holds data of `sensitivity`, if they say
/// anything; its id.
async fn store(h: &Harness, key: &str, sensitivity: Option<&str>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    let sensitivity = sensitivity.map_or("NULL".to_string(), |level| format!("'{level}'"));
    h.run(&[&format!(
        r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
               "provider", "family", "sensitivityOverride")
           VALUES ('{id}', 1, '{{project}}', '{key}', '{key}', 'AWS S3 Bucket', 'aws',
               'Object storage', {sensitivity})"#
    )])
    .await?;
    Ok(id)
}

/// A scan found card numbers in `store`.
async fn holds_card_numbers(h: &Harness, store: Uuid) -> TestResult {
    h.run(&[&format!(
        r#"INSERT INTO "DataStoreFinding" ("version", "projectId", "dataStoreId", "findingKey",
               "dataTypeId", "location", "confidence", "matchCount", "lastSeenAt")
           VALUES (1, '{{project}}', '{store}', 'a', 'credit-card-number', 'invoices.csv', 'High',
               12, '2026-12-16T07:00:00Z')"#
    )])
    .await
}

async fn set(h: &Harness, store: Uuid, column: &str, value: &str) -> TestResult {
    h.run(&[&format!(
        r#"UPDATE "DataStore" SET "{column}" = {value} WHERE "_id" = '{store}'"#
    )])
    .await
}

/// The list: what each entry is for, and how much it matters.
async fn listed(h: &Harness) -> TestResult<Vec<(String, String)>> {
    let text = |row: &Value, column: &str| row[column].as_str().unwrap_or_default().to_string();
    Ok(h.read(ROWS)
        .await?
        .iter()
        .map(|row| (text(row, "value"), text(row, "criticality")))
        .collect())
}

fn entries(of: &[(&str, &str)]) -> Vec<(String, String)> {
    of.iter()
        .map(|(value, criticality)| ((*value).to_string(), (*criticality).to_string()))
        .collect()
}

/// The projects whose risk scores are asked for, one for each job that waits; and none of the
/// jobs any more.
async fn recomputes(h: &Harness) -> TestResult<Vec<Value>> {
    Ok(h.take_jobs()
        .await?
        .into_iter()
        .filter(|(name, _)| name == "SecurityEntityRisk:RecomputeProject")
        .map(|(_, about)| about)
        .collect())
}

/// Writes `data` over the entry for `value`.
async fn change(h: &Harness, value: &str, data: Value, by: &InteractionProps) -> TestResult {
    let id: Uuid = sqlx::query_scalar(
        r#"SELECT "_id" FROM "SecurityEntityCriticality" WHERE "value" = $1 AND "deletedAt" IS NULL"#,
    )
    .bind(value)
    .fetch_one(&h.pool)
    .await?;
    let list = find_table("SecurityEntityCriticality").ok_or("no such table")?;
    let data = data.as_object().cloned().ok_or("not an object")?;
    h.deps
        .service
        .update_one_by_id(list, id, data, None, by)
        .await?;
    Ok(())
}

async fn add(h: &Harness, data: Value, by: &InteractionProps) -> TestResult {
    let list = find_table("SecurityEntityCriticality").ok_or("no such table")?;
    let mut data = data.as_object().cloned().ok_or("not an object")?;
    data.insert("projectId".to_string(), json!(h.project));
    h.deps.service.create(list, data, by, Vec::new()).await?;
    Ok(())
}

#[tokio::test]
async fn each_sensitive_store_counts_for_more_and_the_scores_are_worked_out_once() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    // By what a scan found, by what a person says, and by a person's word over a scan's.
    let invoices = store(&h, "cloud:aws:invoices", None).await?;
    holds_card_numbers(&h, invoices).await?;
    store(&h, "cloud:aws:people", Some("Confidential")).await?;
    let samples = store(&h, "cloud:aws:samples", Some("Internal")).await?;
    holds_card_numbers(&h, samples).await?;
    store(&h, "cloud:aws:logs", None).await?;
    let old = store(&h, "cloud:aws:old", Some("Restricted")).await?;
    set(&h, old, "isArchived", "true").await?;

    evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
    let list = h
        .read(
            r#"SELECT "value", "entityType", "criticality", "description"
               FROM "SecurityEntityCriticality" ORDER BY "value""#,
        )
        .await?;
    assert_eq!(
        list,
        [
            json!({
                "value": "data-store:cloud:aws:invoices",
                "entityType": "Data Store",
                "criticality": "Extreme",
                "description": "Added by Data Security: the store's sensitivity is Restricted.",
            }),
            json!({
                "value": "data-store:cloud:aws:people",
                "entityType": "Data Store",
                "criticality": "High",
                "description": "Added by Data Security: the store's sensitivity is Confidential.",
            }),
        ]
    );
    // It waits a little, so that it is the only one however long the list takes.
    let waits = h
        .read(
            r#"SELECT "available_at" > now() + interval '30 seconds' AS "waits" FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'SecurityEntityRisk:RecomputeProject'"#,
        )
        .await?;
    assert_eq!(waits, [json!({ "waits": true })]);
    assert_eq!(recomputes(&h).await?, [json!({ "projectId": h.project })]);

    // The same again changes nothing.
    let before = h.read(ROWS).await?;
    evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
    assert_eq!(h.read(ROWS).await?, before);
    assert!(recomputes(&h).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_entry_follows_its_store_and_goes_with_it() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let scanned = store(&h, "cloud:aws:scanned", None).await?;
    holds_card_numbers(&h, scanned).await?;
    let orders = store(&h, "cloud:aws:orders", Some("Confidential")).await?;
    let people = store(&h, "cloud:aws:people", Some("Restricted")).await?;
    evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
    let first = h.read(ROWS).await?;
    assert_eq!(
        listed(&h).await?,
        entries(&[
            ("data-store:cloud:aws:orders", "High"),
            ("data-store:cloud:aws:people", "Extreme"),
            ("data-store:cloud:aws:scanned", "Extreme"),
        ])
    );
    recomputes(&h).await?;

    // Three stores change, and the scores are worked out once.
    set(&h, orders, "sensitivityOverride", "'Restricted'").await?;
    set(&h, people, "sensitivityOverride", "'Internal'").await?;
    // The scan's finding is too old by then.
    evaluate_project(&h.deps, h.project, at("2027-03-01T08:00:00Z")).await?;
    let second = h.read(ROWS).await?;
    assert_eq!(
        listed(&h).await?,
        entries(&[("data-store:cloud:aws:orders", "Extreme")])
    );
    assert_eq!(second[0]["_id"], first[0]["_id"], "the same entry");
    assert_eq!(
        second[0]["description"],
        "Added by Data Security: the store's sensitivity is Restricted."
    );
    assert_eq!(recomputes(&h).await?, [json!({ "projectId": h.project })]);

    // No store is left to judge, and the project is judged once more for its last entry.
    set(&h, scanned, "isArchived", "true").await?;
    set(&h, people, "isArchived", "true").await?;
    set(&h, orders, "deletedAt", "now()").await?;
    assert_eq!(evaluation_projects(&h.pool).await?, [h.project]);
    evaluate_project(&h.deps, h.project, at("2027-03-02T08:00:00Z")).await?;
    assert!(listed(&h).await?.is_empty());
    assert_eq!(recomputes(&h).await?, [json!({ "projectId": h.project })]);
    assert!(evaluation_projects(&h.pool).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn what_somebody_wrote_stays_and_takes_the_place_of_data_securitys_own() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let ada = InteractionProps {
        user_id: Some(h.member("ada@example.com").await?.to_string()),
        ..InteractionProps::root()
    };
    let key = InteractionProps {
        api_key_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::root()
    };
    let orders = store(&h, "cloud:aws:orders", Some("Confidential")).await?;
    store(&h, "cloud:aws:people", Some("Restricted")).await?;
    let backups = store(&h, "cloud:aws:backups", Some("Restricted")).await?;
    // Written with an API key, before Data Security comes to it.
    add(
        &h,
        json!({
            "value": "data-store:cloud:aws:backups",
            "entityType": "Data Store",
            "criticality": "Low",
        }),
        &key,
    )
    .await?;
    evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
    assert_eq!(
        listed(&h).await?,
        entries(&[
            ("data-store:cloud:aws:backups", "Low"),
            ("data-store:cloud:aws:orders", "High"),
            ("data-store:cloud:aws:people", "Extreme"),
        ])
    );

    // Ada changes one of Data Security's entries, and writes one for another store in letters
    // of her own.
    change(
        &h,
        "data-store:cloud:aws:orders",
        json!({ "criticality": "Low" }),
        &ada,
    )
    .await?;
    add(
        &h,
        json!({ "value": "Data-Store:Cloud:AWS:People", "criticality": "High" }),
        &ada,
    )
    .await?;
    let theirs = entries(&[
        ("Data-Store:Cloud:AWS:People", "High"),
        ("data-store:cloud:aws:backups", "Low"),
        ("data-store:cloud:aws:orders", "Low"),
    ]);
    let sorted = |mut list: Vec<(String, String)>| {
        list.sort();
        list
    };
    set(&h, orders, "sensitivityOverride", "'Restricted'").await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T09:00:00Z")).await?;
    assert_eq!(sorted(listed(&h).await?), theirs);

    // Theirs stay when the stores are sensitive no longer.
    set(&h, orders, "sensitivityOverride", "'Public'").await?;
    set(&h, backups, "isArchived", "true").await?;
    evaluate_project(&h.deps, h.project, at("2026-12-17T10:00:00Z")).await?;
    assert_eq!(sorted(listed(&h).await?), theirs);
    Ok(())
}

/// (#18163)
#[tokio::test]
async fn an_entry_that_somebody_adds_takes_the_place_of_data_securitys_own() -> TestResult {
    let Some(h) = Harness::start().await? else {
        return Ok(());
    };
    let key = InteractionProps {
        api_key_id: Some(Uuid::new_v4().to_string()),
        ..InteractionProps::root()
    };
    store(&h, "cloud:aws:orders", Some("Restricted")).await?;
    // For data stores alone, and for any kind of entity.
    for entity_type in [json!("Data Store"), Value::Null] {
        h.run(&[r#"DELETE FROM "SecurityEntityCriticality""#])
            .await?;
        evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
        assert_eq!(
            listed(&h).await?,
            entries(&[("data-store:cloud:aws:orders", "Extreme")])
        );
        recomputes(&h).await?;

        let theirs = json!({
            "value": "Data-Store:cloud:aws:Orders",
            "entityType": entity_type,
            "criticality": "Low",
        });
        add(&h, theirs.clone(), &key).await?;
        let low = entries(&[("Data-Store:cloud:aws:Orders", "Low")]);
        assert_eq!(listed(&h).await?, low);
        assert_eq!(recomputes(&h).await?, [json!({ "projectId": h.project })]);
        evaluate_project(&h.deps, h.project, at(JUDGED)).await?;
        assert_eq!(listed(&h).await?, low);
        // Theirs is in the list once, as every entry is.
        let again = add(&h, theirs, &key).await;
        assert!(
            again.is_err_and(|why| why.to_string().ends_with("is already in the list.")),
            "{entity_type}"
        );
    }
    Ok(())
}
