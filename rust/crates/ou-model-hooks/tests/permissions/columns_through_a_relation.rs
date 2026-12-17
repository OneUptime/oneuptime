//! What a read shows of the records it reaches through a relation (Node's
//! `OwnerOnlyColumnPermission`, `RelatedRecordReach` and `QueryPermission
//! .checkRelationQueryPermission`): a person's contact details only to that person, a column held
//! to its own read only where the reader may read it, and no relation of a relation.

use crate::support::{Answer, TestResult, World};
use http::{Method, StatusCode};
use ou_db_pg::find_table;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

fn rows(answer: &Answer) -> &[Value] {
    assert_eq!(answer.status, StatusCode::OK, "{answer:?}");
    answer.body["data"].as_array().map_or(&[], Vec::as_slice)
}

fn assert_refused(answer: &Answer, message: &str) {
    assert_eq!(
        (answer.status, answer.message()),
        (StatusCode::UNPROCESSABLE_ENTITY, message)
    );
}

#[tokio::test]
async fn contact_details_are_read_through_a_rule_only_by_whose_they_are() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    const PHONE: &str = "+15550100";
    let person = world.member(&[]).await?;
    let admin = world.member(&["ProjectAdmin"]).await?;
    let number = world
        .row(
            "UserSMS",
            json!({
                "projectId": world.project, "userId": person.user, "phone": PHONE,
                "verificationCode": "123456",
            }),
        )
        .await?;
    world
        .row(
            "UserNotificationRule",
            json!({
                "projectId": world.project, "userId": person.user, "userSmsId": number,
                "ruleType": "When on-call policy is executed",
            }),
        )
        .await?;
    const LIST: &str = "user-notification-rule/get-list";
    let reads_phone = |query: Value| json!({ "query": query, "select": { "userId": true, "userSms": { "phone": true } } });
    let by_phone = |mut query: Value| {
        query["userSms"] = json!({ "phone": PHONE });
        json!({ "query": query, "select": { "userId": true } })
    };

    // Named as the tables name themselves.
    let number_of = find_table("UserSMS")
        .ok_or("no UserSMS table")?
        .singular_name;
    let rule_of = find_table("UserNotificationRule")
        .ok_or("no UserNotificationRule table")?
        .singular_name;
    let of_everyone = world
        .ask(&admin, Method::POST, LIST, reads_phone(json!({})))
        .await?;
    assert_refused(
        &of_everyone,
        &format!("You do not have permissions to read phone of {number_of} through userSms on {rule_of}. This column belongs to the user it was created for, so it can only be read by a query restricted to your own records."),
    );
    let found_by_it = world
        .ask(&admin, Method::POST, LIST, by_phone(json!({})))
        .await?;
    assert_refused(
        &found_by_it,
        &format!("You do not have permissions to query on phone of {number_of} through userSms on {rule_of}. This column belongs to the user it was created for, so it can only be queried by a request restricted to your own records."),
    );
    // A list of somebody else's, or of everyone else's, is not the caller's own.
    for user in [
        json!(person.user),
        json!({ "_type": "Includes", "value": [admin.user, person.user] }),
    ] {
        let theirs = reads_phone(json!({ "userId": user }));
        let refused = world.ask(&admin, Method::POST, LIST, theirs).await?;
        assert_eq!(
            refused.status,
            StatusCode::UNPROCESSABLE_ENTITY,
            "{refused:?}"
        );
    }

    // The admin still reads the rules, and each person their own number.
    let without = json!({ "query": {}, "select": { "userId": true } });
    let listed = world.ask(&admin, Method::POST, LIST, without).await?;
    assert_eq!(rows(&listed).len(), 1);
    let own = json!({ "userId": person.user });
    for body in [reads_phone(own.clone()), by_phone(own)] {
        let listed = world.ask(&person, Method::POST, LIST, body).await?;
        assert_eq!(rows(&listed).len(), 1);
    }
    let own = reads_phone(json!({ "userId": person.user }));
    let listed = world.ask(&person, Method::POST, LIST, own).await?;
    // As the API writes a phone number: typed.
    assert_eq!(
        rows(&listed)[0]["userSms"]["phone"],
        json!({ "_type": "Phone", "value": PHONE })
    );
    Ok(())
}

/// A data store carrying `label`, and a data asset in it, both named `name`.
async fn store_with_an_asset(world: &World, name: &str, label: Uuid) -> TestResult {
    let store = world
        .row(
            "DataStore",
            json!({
                "projectId": world.project, "name": name, "storeKey": name, "kind": "S3",
                "sensitivity": "Restricted", "riskScore": 80,
            }),
        )
        .await?;
    world
        .link("DataStoreLabel", ("dataStoreId", store), ("labelId", label))
        .await?;
    world
        .row(
            "DataAsset",
            json!({
                "projectId": world.project, "name": name, "assetKey": name, "dataStoreId": store,
            }),
        )
        .await?;
    Ok(())
}

#[tokio::test]
async fn a_stores_facts_are_read_through_its_assets_only_where_they_may_be_read() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let (eu, us) = (world.label("eu").await?, world.label("us").await?);
    store_with_an_asset(&world, "eu", eu).await?;
    store_with_an_asset(&world, "us", us).await?;
    let some = world.member(&["ReadDataAsset"]).await?;
    world.grant_on_label(&some, "ReadDataStore", eu).await?;
    let every = world.member(&["ReadDataAsset", "ReadDataStore"]).await?;
    const LIST: &str = "data-asset/get-list";
    let with_stores = json!({
        "query": {},
        "select": {
            "name": true,
            "dataStore": { "name": true, "sensitivity": true, "riskScore": true },
        },
    });
    // Each asset's store, by the asset's name.
    let stores = |answer: &Answer| -> BTreeMap<String, Value> {
        rows(answer)
            .iter()
            .map(|row| {
                (
                    row["name"].as_str().unwrap_or_default().to_string(),
                    row["dataStore"].clone(),
                )
            })
            .collect()
    };
    let read = |store: &Value| {
        (
            store["name"].clone(),
            store["sensitivity"].clone(),
            store["riskScore"].as_f64(),
        )
    };
    let listed = world
        .ask(&some, Method::POST, LIST, with_stores.clone())
        .await?;
    let listed = stores(&listed);
    assert_eq!(
        (read(&listed["eu"]), read(&listed["us"])),
        (
            (json!("eu"), json!("Restricted"), Some(80.0)),
            // Its name is every reader's of the asset; its facts are not.
            (json!("us"), Value::Null, None),
        )
    );
    let listed = world.ask(&every, Method::POST, LIST, with_stores).await?;
    let listed = stores(&listed);
    assert_eq!(
        read(&listed["us"]),
        (json!("us"), json!("Restricted"), Some(80.0))
    );

    // A match says what the store holds, so a filter matches only where it may be read.
    let by_sensitivity = json!({
        "query": { "dataStore": { "sensitivity": "Restricted" } }, "select": { "name": true },
    });
    for (who, found) in [(&some, vec!["eu"]), (&every, vec!["eu", "us"])] {
        let listed = world
            .ask(who, Method::POST, LIST, by_sensitivity.clone())
            .await?;
        let mut names: Vec<&str> = rows(&listed)
            .iter()
            .filter_map(|row| row["name"].as_str())
            .collect();
        names.sort_unstable();
        assert_eq!(names, found);
    }
    // Its name, which every reader of the asset reads, finds either.
    let by_name = json!({ "query": { "dataStore": { "name": "us" } }, "select": { "name": true } });
    let listed = world.ask(&some, Method::POST, LIST, by_name).await?;
    assert_eq!(rows(&listed).len(), 1);
    Ok(())
}

#[tokio::test]
async fn a_relation_of_a_relation_is_not_selected() -> TestResult {
    let Some(world) = World::new().await? else {
        return Ok(());
    };
    let member = world.member(&["ProjectMember"]).await?;
    const LIST: &str = "incident-internal-note/get-list";
    let deep = json!({
        "query": {}, "select": { "note": true, "incident": { "incidentEpisode": { "title": true } } },
    });
    let refused = world.ask(&member, Method::POST, LIST, deep).await?;
    assert_eq!(
        (refused.status, refused.message()),
        (
            StatusCode::BAD_REQUEST,
            "You cannot query deep relations. Querying deep relations is not supported."
        )
    );
    let one_level = json!({
        "query": {}, "select": { "note": true, "incident": { "title": true } },
    });
    let listed = world.ask(&member, Method::POST, LIST, one_level).await?;
    assert_eq!(rows(&listed), &[] as &[Value]);
    Ok(())
}
