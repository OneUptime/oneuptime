//! What Ask AI changes on a store: its responses through the cloud, and its owners.

use super::*;
use ou_domain_core::cloud_savings::aws::AwsKeys;
use ou_domain_core::cloud_savings::clouds::Clouds;
use ou_domain_platform::data_security::response::actions::ALL_RESPONSE_ACTIONS;
use std::collections::BTreeSet;

/// Every response, on every kind of store it fits: the action, the kind, and the names the
/// Dashboard's lists give its card's title, what it changes, what it stops and what it costs.
const RESPONSES: &str = "\
Block public access | AWS S3 Bucket | blockPublicAccess | blockPublicAccessS3 | blockPublicAccessS3 |
Block public access | Azure Storage Account | blockPublicAccess | blockPublicAccessAzure | blockPublicAccessAzure |
Block public access | Google Cloud Storage Bucket | blockPublicAccess | blockPublicAccessGcp | blockPublicAccessGcp |
Revoke sharing | AWS RDS Snapshot | revokeSharing | revokeSharingSnapshot | revokeSharing |
Revoke sharing | AWS RDS Instance | revokeSharing | revokeSharingSnapshots | revokeSharing |
Revoke sharing | AWS Aurora Cluster | revokeSharing | revokeSharingSnapshots | revokeSharing |
Revoke sharing | AWS DocumentDB Cluster | revokeSharing | revokeSharingSnapshots | revokeSharing |
Turn on versioning | AWS S3 Bucket | turnOnVersioning | turnOnVersioning |  | versioning
Turn on versioning | Google Cloud Storage Bucket | turnOnVersioning | turnOnVersioning |  | versioning
Turn on soft delete | Azure Storage Account | turnOnSoftDelete | turnOnSoftDelete |  | softDelete
Turn off object ACLs | AWS S3 Bucket | turnOffObjectAcls | turnOffObjectAcls | turnOffObjectAcls |
Turn on uniform access | Google Cloud Storage Bucket | turnOnUniformAccess | turnOnUniformAccess | turnOnUniformAccess |
Require secure transfer | Azure Storage Account | requireSecureTransfer | requireSecureTransfer | requireSecureTransfer |
Turn on point-in-time recovery | AWS DynamoDB Table | turnOnPointInTimeRecovery | turnOnPointInTimeRecovery |  | pointInTimeRecovery";

/// Every response, on every kind of store it fits: what the card says is what the Dashboard's
/// list says of it, name by name.
#[tokio::test]
async fn a_response_says_what_it_changes_what_stops_working_and_what_it_costs() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = Asker::owner(&platform).await?;
    let connection = insert_connection(&platform, "Production", "block").await?;
    let responses: Vec<[&str; 6]> = RESPONSES
        .lines()
        .map(|row| {
            let mut columns = row.split('|').map(str::trim);
            std::array::from_fn(|_| columns.next().unwrap_or_default())
        })
        .collect();
    let offered: BTreeSet<(&str, &str)> = ALL_RESPONSE_ACTIONS
        .iter()
        .flat_map(|action| {
            let (name, kinds) = (action.as_str(), action.supported_kinds());
            kinds.iter().map(move |kind| (name, *kind))
        })
        .collect();
    let shown: BTreeSet<(&str, &str)> = responses.iter().map(|row| (row[0], row[1])).collect();
    assert_eq!(shown, offered);

    let of = |list: &str, name: &str| -> TestResult<Vec<String>> {
        if name.is_empty() {
            return Ok(Vec::new());
        }
        Ok(vec![dashboard_sentence(list, name)?.to_string()])
    };
    for [action, kind, title, changes, stops, costs] in responses {
        let store = insert_store(&platform, "invoices", kind, Some(connection)).await?;
        let mut expected = Card {
            title: dashboard_sentence("TITLES", title)?.replace("{{store}}", "\"invoices\""),
            changes: of("CHANGES", changes)?,
            stops_working: of("STOPS_WORKING", stops)?,
            costs: of("COSTS", costs)?,
            asks_because: Some(dashboard_sentence("ASKS_BECAUSE", "respond")?.to_string()),
        };
        expected
            .changes
            .extend(of("CHANGES", "checkedAgainRightAfter")?);
        let card = ada
            .card(
                "respond_on_data_store",
                // A model writes an action's name in any case.
                &json!({ "dataStoreId": store, "action": action.to_uppercase() }),
            )
            .await?;
        assert_eq!(card, expected, "{action} on {kind}");
    }

    // The two sentences a person decides by, as they are read.
    let bucket = insert_store(&platform, "invoices", "AWS S3 Bucket", Some(connection)).await?;
    let card = ada
        .card(
            "respond_on_data_store",
            &json!({ "dataStoreId": bucket, "action": "Block public access" }),
        )
        .await?;
    assert_eq!(card.title, "Block public access to \"invoices\"");
    assert_eq!(
        card.stops_working,
        lines(&["Anything that reads it publicly - a website, a download link - stops working."])
    );
    Ok(())
}

/// A response the store cannot take now is not offered, and the model is told why.
#[tokio::test]
async fn a_response_that_cannot_run_is_not_offered_and_says_why() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = Asker::owner(&platform).await?;
    let on = insert_connection(&platform, "Production", "block").await?;
    let off = insert_connection(&platform, "Read only", "off").await?;
    let gone = insert_connection(&platform, "Turned off", "block").await?;
    let bucket = "AWS S3 Bucket";
    let public = insert_store(&platform, "website", bucket, Some(on)).await?;
    platform
        .run(&[
            &format!(r#"UPDATE "CloudConnection" SET "isEnabled" = false WHERE "_id" = '{gone}'"#),
            &format!(
                r#"UPDATE "DataStore" SET "isPublicByDesign" = true WHERE "_id" = '{public}'"#
            ),
        ])
        .await?;
    let cannot_run = "Nothing proposed: It cannot run from OneUptime now: ";
    for (store, action, why) in [
        (
            insert_store(&platform, "invoices", bucket, Some(off)).await?,
            "Block public access",
            format!("{cannot_run}the store's cloud connection does not have Data security response turned on."),
        ),
        (
            insert_store(&platform, "invoices", bucket, Some(gone)).await?,
            "Block public access",
            format!("{cannot_run}the store's cloud connection is gone or turned off,"),
        ),
        (
            insert_store(&platform, "invoices", bucket, None).await?,
            "Turn on versioning",
            format!("{cannot_run}the store was not found through a cloud connection,"),
        ),
        (
            public,
            "Block public access",
            format!("{cannot_run}the store is marked public by design, so its public access stays."),
        ),
        (
            insert_store(&platform, "files", "Azure Storage Account", Some(on)).await?,
            "Turn on versioning",
            "Nothing proposed: \"Turn on versioning\" does not apply to a store of this kind. It applies to: Block public access, Turn on soft delete, Require secure transfer.".to_string(),
        ),
        (
            insert_store(&platform, "orders", "PostgreSQL", None).await?,
            "Block public access",
            "Nothing proposed: \"Block public access\" does not apply to a store of this kind. It applies to: none.".to_string(),
        ),
        (
            Uuid::new_v4(),
            "Block public access",
            "Nothing proposed: the store was not found, or the person may not read it.".to_string(),
        ),
        (
            public,
            "Delete the store",
            "Nothing proposed: pass a store's dataStoreId and action, one of Block public access, Revoke sharing,".to_string(),
        ),
    ] {
        let told = ada
            .refusal(
                "respond_on_data_store",
                &json!({ "dataStoreId": store, "action": action }),
            )
            .await?;
        assert!(told.starts_with(&why), "{told}");
    }
    // What makes one store public keeps none of its other changes from it.
    ada.card(
        "respond_on_data_store",
        &json!({ "dataStoreId": public, "action": "Turn on versioning" }),
    )
    .await?;
    Ok(())
}

/// A response Ask AI makes is the person's: the timelines of the store and of its issue say who.
#[tokio::test]
async fn a_response_is_made_in_the_name_of_the_person_who_approved_it() -> TestResult {
    let keys = AwsKeys {
        access_key_id: "SERVERKEY".to_string(),
        secret_access_key: "SERVERSECRET".to_string(),
        session_token: None,
    };
    let clouds = Arc::new(Clouds::local("http://127.0.0.1:9", keys)?);
    let Some(platform) = Platform::start_with_clouds(clouds).await? else {
        return Ok(());
    };
    let ada = Asker::owner(&platform).await?;
    let connection = insert_connection(&platform, "Production", "block").await?;
    // None of its snapshots is shared, so its cloud has nothing to be asked.
    let store = insert_store(&platform, "orders", "AWS RDS Instance", Some(connection)).await?;
    let issue = insert_issue(&platform, store, "snapshot-public", "A snapshot is shared").await?;

    let done = ada
        .done(
            "respond_on_data_store",
            &json!({
                "dataStoreId": store,
                "action": "Revoke sharing",
                "dataSecurityIssueId": issue,
            }),
        )
        .await?;
    assert!(
        done.told
            .starts_with("Revoke sharing on the store \"orders\": "),
        "{}",
        done.told
    );
    assert_eq!(done.title, "Revoke sharing");
    assert_eq!(done.link, store_view(store));
    assert_eq!(
        platform
            .read(&format!(
                r#"SELECT "dataStoreFeedEventType" AS "event", "userId" FROM "DataStoreFeed"
                    WHERE "dataStoreId" = '{store}'
                   UNION ALL
                   SELECT "dataSecurityIssueFeedEventType", "userId" FROM "DataSecurityIssueFeed"
                    WHERE "dataSecurityIssueId" = '{issue}'"#
            ))
            .await?,
        vec![json!({ "event": "ResponseActionTaken", "userId": ada.user }); 2]
    );
    Ok(())
}

/// Owners by name: the card names who starts and who stops being told, and only they change.
#[tokio::test]
async fn owners_change_as_their_card_named_them() -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let ada = Asker::owner(&platform).await?;
    let store = insert_store(&platform, "invoices", "PostgreSQL", None).await?;
    let (payments, _) = insert_team(&platform, "Payments", "Grace Hopper").await?;
    let (_, linus) = insert_team(&platform, "Kernel", "Linus").await?;
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "dataStoreId", "userId")
               VALUES (1, '{{project}}', '{store}', '{linus}')"#
        )])
        .await?;
    let change = json!({
        "dataStoreId": store,
        "add": ["grace hopper", "Payments"],
        "remove": ["Linus"],
    });
    assert_eq!(
        ada.card("set_data_store_owners", &change).await?,
        Card {
            title: "Change the owners of \"invoices\"".to_string(),
            changes: lines(&[
                "Grace Hopper, Payments become owners of the store: each new issue on it is emailed to them.",
                "Linus stop being owners of the store: its new issues are no longer emailed to them.",
            ]),
            stops_working: lines(&["Linus are no longer told about the store's new issues."]),
            costs: Vec::new(),
            asks_because: Some(
                "Asks first in every mode: it changes who is told about the store's issues."
                    .to_string()
            ),
        }
    );
    assert_eq!(
        ada.refusal(
            "set_data_store_owners",
            &json!({ "dataStoreId": store, "add": ["Payments", "Nobody Known"] })
        )
        .await?,
        "Nothing proposed: no member or team of this project is named \"Nobody Known\". Ask the person who they meant."
    );
    assert!(ada
        .refusal(
            "set_data_store_owners",
            &json!({ "dataStoreId": store, "add": ["Linus"], "remove": ["Payments"] })
        )
        .await?
        .starts_with("Nothing proposed: nothing would change"));

    let done = ada.done("set_data_store_owners", &change).await?;
    assert_eq!(
        done.told,
        "Owners of the store \"invoices\" changed. Added: Grace Hopper, Payments. Removed: Linus. Its timeline says so."
    );
    assert_eq!(done.title, "Owners changed");
    assert_eq!(done.lines, lines(&["Owners changed"]));
    assert_eq!(done.link, store_view(store));
    let owners = platform
        .read(&format!(
            r#"SELECT "name" FROM "DataStoreOwnerUser" AS "o" JOIN "User" ON "User"."_id" = "userId"
                WHERE "dataStoreId" = '{store}' AND "o"."deletedAt" IS NULL
               UNION ALL
               SELECT "teamId"::text FROM "DataStoreOwnerTeam"
                WHERE "dataStoreId" = '{store}' AND "deletedAt" IS NULL"#
        ))
        .await?;
    assert_eq!(
        owners,
        vec![
            json!({ "name": "Grace Hopper" }),
            json!({ "name": payments })
        ]
    );
    Ok(())
}
