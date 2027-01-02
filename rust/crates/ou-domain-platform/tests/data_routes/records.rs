//! The GDPR record of processing (`/data-security/record-of-processing`), and a person's answer
//! to one of its fields (`/data-store/:id/record-field`): what the Dashboard's Compliance page
//! and Review Drafts read, and what each press leaves in the store.

use crate::common::TestResult;
use crate::support::{refused, Platform};
use axum::http::StatusCode;
use serde_json::{json, Value};
use uuid::Uuid;

/// The row of `store` in a record.
fn row_of(record: &Value, store: Uuid) -> TestResult<&Value> {
    record["rows"]
        .as_array()
        .and_then(|rows| {
            rows.iter()
                .find(|row| row["dataStoreId"] == json!(store.to_string()))
        })
        .ok_or_else(|| format!("no row of {store} in {record}").into())
}

/// The view of `field` in a row.
fn field_of<'a>(row: &'a Value, field: &str) -> TestResult<&'a Value> {
    row["fields"]
        .as_array()
        .and_then(|fields| fields.iter().find(|view| view["field"] == json!(field)))
        .ok_or_else(|| format!("no field {field} in {row}").into())
}

#[tokio::test]
async fn the_record_lists_the_stores_with_personal_data_the_reader_may_read_with_what_article_30_asks(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let reader = platform.member("SecurityViewer").await?;
    let (orders, logs, keys, replica, gone) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    let (elsewhere, their_team, dora) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    let (checkout, search, team, ada, bob, carol) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    platform
        .run(&[
            // The project keeps its logs for 30 days, its errors for 90.
            r#"UPDATE "Project" SET "defaultTelemetryRetentionInDays" = 30,
                      "telemetryRetentionConfig" = '{"logs": {"bySeverity": {"Error": 90}}}'
               WHERE "_id" = '{project}'"#,
            &format!(
                r#"INSERT INTO "Service" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{checkout}', 1, '{{project}}', 'checkout', 'checkout'),
                          ('{search}', 1, '{{project}}', 'search', 'search')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind", "region",
                                            "environment", "sensitivity", "dataCategories", "dataTypeIds",
                                            "subjectCountries", "estimatedRecords", "posture", "purpose",
                                            "recordDrafts", "serviceId", "isArchived", "createdAt")
                   VALUES ('{orders}', 1, '{{project}}', 'orders', 'a', 'PostgreSQL', 'eu-central-1', 'Production',
                           'Restricted', '["Contact and identity", "Financial"]',
                           '["email-address", "credit-card-number"]', '["DE"]', 250000,
                           '{{"replicationRegions": ["us-east-1"]}}', ' Billing ',
                           '{{"fields": {{"legalBasis": {{"draft": {{"value": "Contract", "reason": "Orders are sales.",
                              "factKeys": ["store"], "factsHash": "h", "draftedAt": "2026-12-01T00:00:00.000Z"}}}}}},
                              "facts": [{{"id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted"}}]}}',
                           NULL, false, now() - interval '2 days'),
                          ('{logs}', 1, '{{project}}', 'checkout logs', 'b', 'Logs', NULL, 'Production', 'Confidential',
                           '["Contact and identity"]', '["email-address"]', NULL, NULL, NULL, NULL, NULL,
                           '{checkout}', false, now() - interval '1 day'),
                          ('{keys}', 1, '{{project}}', 'vault', 'c', 'PostgreSQL', NULL, 'Production', 'Restricted',
                           '["Secrets and credentials"]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, now()),
                          ('{replica}', 1, '{{project}}', 'orders replica', 'd', 'PostgreSQL', 'us-west-2',
                           'Production', 'Public', NULL, NULL, NULL, NULL, NULL, NULL, NULL, NULL, false, now()),
                          ('{gone}', 1, '{{project}}', 'old orders', 'e', 'PostgreSQL', NULL, 'Production', 'Public',
                           '["Contact and identity"]', NULL, NULL, NULL, NULL, NULL, NULL, NULL, true, now())"#
            ),
            &format!(
                r#"INSERT INTO "DataSecurityFlow" ("version", "projectId", "flowKey", "kind", "sourceDataStoreId",
                                                   "serviceId", "destinationDataStoreId", "destination")
                   VALUES (1, '{{project}}', 'f1', 'Uses', '{orders}', '{checkout}', NULL, NULL),
                          (1, '{{project}}', 'f2', 'External Host', NULL, '{checkout}', NULL, 'api.stripe.com'),
                          (1, '{{project}}', 'f3', 'Copy', '{orders}', NULL, '{replica}', NULL),
                          (1, '{{project}}', 'f4', 'External Host', NULL, '{search}', NULL, 'api.unrelated.com')"#
            ),
            // Its owners: Ada herself, and Bob through a team; Carol is only invited, by a
            // name the project typed for her.
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{ada}', 1, 'ada@example.com', 'Ada Lovelace', '{ada}'),
                          ('{bob}', 1, 'bob@example.com', NULL, '{bob}'),
                          ('{carol}', 1, 'carol@example.com', 'Carol Account', '{carol}')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{team}', 1, '{{project}}', 'Payments', 'payments')"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation",
                                             "inviteeName")
                   VALUES (1, '{{project}}', '{team}', '{bob}', true, NULL),
                          (1, '{{project}}', '{team}', '{carol}', false, 'Carol from Payments'),
                          (1, '{{project}}', NULL, '{ada}', true, NULL)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId")
                   VALUES (1, '{{project}}', '{ada}', '{orders}'), (1, '{{project}}', '{carol}', '{orders}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreOwnerTeam" ("version", "projectId", "teamId", "dataStoreId")
                   VALUES (1, '{{project}}', '{team}', '{orders}')"#
            ),
            // Dora is none, by the rows of another project than the store's.
            &format!(
                r#"INSERT INTO "User" ("_id", "version", "email", "name", "slug")
                   VALUES ('{dora}', 1, 'dora@example.com', 'Dora', '{dora}')"#
            ),
            &format!(
                r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
                   VALUES ('{elsewhere}', 1, 'Elsewhere', 'elsewhere')"#
            ),
            &format!(
                r#"INSERT INTO "Team" ("_id", "version", "projectId", "name", "slug")
                   VALUES ('{their_team}', 1, '{elsewhere}', 'Theirs', 'theirs')"#
            ),
            &format!(
                r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
                   VALUES (1, '{elsewhere}', '{their_team}', '{dora}', true)"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreOwnerUser" ("version", "projectId", "userId", "dataStoreId")
                   VALUES (1, '{elsewhere}', '{dora}', '{orders}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreOwnerTeam" ("version", "projectId", "teamId", "dataStoreId")
                   VALUES (1, '{elsewhere}', '{their_team}', '{orders}')"#
            ),
        ])
        .await?;

    let (status, record) = platform
        .post_api(&reader, "/data-security/record-of-processing", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    // The stores that hold personal data, newest first: not the secrets, nor the archived one.
    let rows: Vec<&Value> = record["rows"].as_array().into_iter().flatten().collect();
    assert_eq!(
        rows.iter()
            .map(|row| row["name"].clone())
            .collect::<Vec<_>>(),
        vec![json!("checkout logs"), json!("orders")]
    );
    assert_eq!(
        record["counts"],
        json!({ "toReview": 1, "complete": 0, "incomplete": 1 })
    );
    // A viewer reads the record, but changes no store and asks for no draft.
    assert_eq!(record["isAiEnabled"], true);
    assert_eq!(record["isAutomaticAiOn"], false);
    assert_eq!(record["canEdit"], false);
    assert_eq!(record["canDraft"], false);

    let row = row_of(&record, orders)?;
    assert_eq!(row["kind"], "PostgreSQL");
    assert_eq!(row["region"], "eu-central-1");
    assert_eq!(row["sensitivity"], "Restricted");
    assert_eq!(
        row["dataTypeNames"],
        json!(["Email address", "Card number"])
    );
    assert_eq!(row["frameworks"], json!(["GDPR", "CCPA", "PCI DSS"]));
    let mut owners: Vec<String> = row["owners"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|owner| owner.as_str().map(str::to_string))
        .collect();
    owners.sort();
    assert_eq!(
        owners,
        vec![
            "Ada Lovelace".to_string(),
            "Carol from Payments".to_string(),
            "bob@example.com".to_string()
        ]
    );
    // The team's words, trimmed; a draft waits beside an empty legal basis.
    assert_eq!(row["purpose"], "Billing");
    assert_eq!(field_of(row, "purpose")?["status"], "Written");
    let basis = field_of(row, "legalBasis")?;
    assert_eq!(basis["status"], "Drafted");
    assert_eq!(basis["value"], "");
    assert_eq!(basis["draft"]["value"], "Contract");
    assert_eq!(basis["draft"]["draftedAt"], "2026-12-01T00:00:00.000Z");
    assert_eq!(row["legalBasis"], "");
    assert_eq!(field_of(row, "retention")?["status"], "Empty");
    assert_eq!(field_of(row, "dataSubjects")?["value"], json!([]));
    assert_eq!(row["state"], "ToReview");
    // Who receives its data: the outside host its service calls, and the store with a copy.
    assert_eq!(
        row["recipients"],
        json!([
            { "kind": "ExternalHost", "name": "api.stripe.com", "via": ["checkout"] },
            { "kind": "Copy", "name": "orders replica", "via": [], "dataStoreId": replica.to_string() },
        ])
    );
    // Where it leaves Germany: replicated to, and copied in, the United States.
    assert_eq!(
        row["transfers"],
        json!([
            { "route": "Replication", "fromCountries": ["DE"], "toCountry": "US", "toRegion": "us-east-1", "leavesEea": true },
            { "route": "Copy", "fromCountries": ["DE"], "toCountry": "US", "toRegion": "us-west-2", "leavesEea": true,
              "copyStoreName": "orders replica" },
        ])
    );
    assert_eq!(row["transfersUnknownBecause"], Value::Null);
    assert_eq!(row["impactAssessment"]["status"], "Needed");
    let triggers: Vec<Value> = row["impactAssessment"]["triggers"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|trigger| trigger["trigger"].clone())
        .collect();
    assert_eq!(
        triggers,
        vec![json!("LargeScale"), json!("LeavesCountries")]
    );
    assert!(row.get("facts").is_none(), "{row}");
    assert!(row.get("declared").is_none(), "{row}");

    // A telemetry store's retention is the one set for its records, read now.
    let row = row_of(&record, logs)?;
    assert_eq!(row["retention"], "30 days, some records up to 90 days");
    assert_eq!(field_of(row, "retention")?["status"], "FilledIn");
    assert_eq!(
        row["telemetryRetention"],
        json!({ "signal": "logs", "days": 30, "maxDays": 90 })
    );
    // Whose data it holds is not known, so nothing is guessed of its transfers.
    assert_eq!(row["transfers"], json!([]));
    assert_eq!(row["transfersUnknownBecause"], "NoSubjectCountries");
    assert_eq!(row["state"], "Incomplete");
    Ok(())
}

#[tokio::test]
async fn one_store_s_row_carries_its_facts_and_a_store_the_reader_may_not_read_is_not_found(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let reader = platform.member("SecurityMember").await?;
    let label = Uuid::new_v4().to_string();
    let (labelled, _) = platform
        .member_with(&[("ReadDataStore", &[label.clone()][..])])
        .await?;
    let (orders, keys) = (Uuid::new_v4(), Uuid::new_v4());
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "dataCategories", "recordDrafts")
                   VALUES ('{orders}', 1, '{{project}}', 'orders', 'a', 'PostgreSQL', '["Health"]',
                           '{{"facts": [{{"id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted"}}]}}'),
                          ('{keys}', 1, '{{project}}', 'vault', 'b', 'PostgreSQL', '["Secrets and credentials"]', NULL)"#
            ),
            r#"UPDATE "Project" SET "enableAutomaticDataSecurityAi" = true WHERE "_id" = '{project}'"#,
        ])
        .await?;
    let (status, record) = platform
        .post_api(
            &reader,
            "/data-security/record-of-processing",
            json!({ "dataStoreId": orders.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    let row = row_of(&record, orders)?;
    assert_eq!(
        row["facts"],
        json!([{ "id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted",
                 "dataTypes": [], "categories": [] }])
    );
    assert_eq!(row["impactAssessment"]["status"], "Needed");
    // A member who may change this store may ask OneUptime AI to draft it.
    assert_eq!(
        (
            &record["canEdit"],
            &record["canDraft"],
            &record["isAutomaticAiOn"]
        ),
        (&json!(true), &json!(true), &json!(true))
    );
    // A store with no personal data has no row; one not there is not found.
    let (status, record) = platform
        .post_api(
            &reader,
            "/data-security/record-of-processing",
            json!({ "dataStoreId": keys.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["rows"], json!([]));
    let (status, answer) = platform
        .post_api(
            &reader,
            "/data-security/record-of-processing",
            json!({ "dataStoreId": Uuid::new_v4().to_string() }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::NOT_FOUND,
            refused("This data store could not be found.")
        )
    );
    // A reader held to a label reads the rows of the stores it is on, and none of the others.
    let (status, record) = platform
        .post_api(&labelled, "/data-security/record-of-processing", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["rows"], json!([]));
    let (status, answer) = platform
        .post_api(
            &labelled,
            "/data-security/record-of-processing",
            json!({ "dataStoreId": orders.to_string() }),
        )
        .await?;
    assert_eq!(status, StatusCode::NOT_FOUND, "{answer}");
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'eu', 'eu', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{orders}', '{label}')"#
            ),
        ])
        .await?;
    let (status, record) = platform
        .post_api(&labelled, "/data-security/record-of-processing", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    row_of(&record, orders)?;
    assert_eq!(record["canEdit"], false);
    Ok(())
}

/// The store's record columns and its drafts, as they are stored.
async fn stored(platform: &Platform, store: Uuid) -> TestResult<Value> {
    platform
        .read(&format!(
            r#"SELECT "purpose", "retention", "legalBasis", "dataSubjects", "recordDrafts",
                      "lastModifiedByUserId"
               FROM "DataStore" WHERE "_id" = '{store}'"#
        ))
        .await?
        .into_iter()
        .next()
        .ok_or_else(|| "the store is gone".into())
}

#[tokio::test]
async fn a_person_confirms_a_draft_writes_their_own_words_and_keeps_or_takes_a_proposal(
) -> TestResult {
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let (member, member_id) = platform.member_with(&[("SecurityMember", &[][..])]).await?;
    let viewer = platform.member("SecurityViewer").await?;
    let store = Uuid::new_v4();
    // `getRecordValueHash("Contract")`: the SHA-256 of `"Contract"`, as Node keeps it.
    let contract_hash = "733e9ab34898e5d79b4639140672a30cbfb6ba0be62aa194c0f70ee2909fd1c7";
    platform
        .run(&[&format!(
            r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                        "dataCategories", "legalBasis", "recordDrafts")
               VALUES ('{store}', 1, '{{project}}', 'orders', 'a', 'PostgreSQL', '["Contact and identity"]',
                       'Contract',
                       '{{"facts": [{{"id": "F1", "key": "store", "kind": "StoreHolds", "sensitivity": "Restricted"}}],
                          "fields": {{
                            "purpose": {{"draft": {{"value": "Billing", "reason": "Invoices.", "factKeys": ["store"],
                                                  "factsHash": "h1", "draftedAt": "2026-12-01T00:00:00.000Z"}}}},
                            "legalBasis": {{"confirmed": {{"valueHash": "{contract_hash}", "factKeys": ["store"],
                                                         "factsHash": "old", "facts": []}},
                                           "proposed": {{"value": "Legitimate interests", "factKeys": ["store"],
                                                         "factsHash": "h2", "draftedAt": "2026-12-02T00:00:00.000Z"}}}}
                          }}}}')"#
        )])
        .await?;
    let press = |body: Value| {
        let platform = &platform;
        let member = member.clone();
        async move {
            platform
                .post_api(&member, &format!("/data-store/{store}/record-field"), body)
                .await
        }
    };

    // A field nobody names, or a way nobody can answer it, is refused in words.
    let (status, answer) = press(json!({ "field": "dreams", "action": "Confirm" })).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("Say which field of the record to change, and how: confirm its draft, write it, or take or keep a proposed change.")
        )
    );
    // A viewer may read the record, not answer for it.
    let (status, answer) = platform
        .post_api(
            &viewer,
            &format!("/data-store/{store}/record-field"),
            json!({ "field": "purpose", "action": "Confirm" }),
        )
        .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::UNPROCESSABLE_ENTITY,
            refused("You do not have permission to do this in Data Security.")
        )
    );

    // The draft the person was shown, and only it, is confirmed into the record as theirs.
    let before = stored(&platform, store).await?;
    let (status, answer) = press(json!({
        "field": "purpose", "action": "Confirm", "shownDraftedAt": "2026-11-30T00:00:00.000Z",
    }))
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This draft changed or was confirmed since you opened it, so nothing was done. Look at the field again.")
        )
    );
    assert_eq!(stored(&platform, store).await?, before);
    let (status, answer) = press(json!({
        "field": "purpose", "action": "Confirm", "shownDraftedAt": "2026-12-01T00:00:00.000Z",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(answer["row"]["purpose"], "Billing");
    assert_eq!(field_of(&answer["row"], "purpose")?["status"], "Confirmed");
    assert!(answer["row"].get("facts").is_some(), "{answer}");
    let after = stored(&platform, store).await?;
    assert_eq!(after["purpose"], "Billing");
    assert_eq!(after["lastModifiedByUserId"], member_id);
    let confirmed = &after["recordDrafts"]["fields"]["purpose"]["confirmed"];
    assert_eq!(confirmed["confirmedByUserId"], member_id);
    assert_eq!(confirmed["factsHash"], "h1");
    assert_eq!(confirmed["facts"][0]["key"], "store");
    assert!(after["recordDrafts"]["fields"]["purpose"]
        .get("draft")
        .is_none());

    // A confirmed value whose facts changed: kept, the proposal beside it dropped.
    let (status, answer) =
        press(json!({ "field": "legalBasis", "action": "KeepConfirmed" })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        field_of(&answer["row"], "legalBasis")?["status"],
        "Confirmed"
    );
    let after = stored(&platform, store).await?;
    assert_eq!(after["legalBasis"], "Contract");
    let kept = &after["recordDrafts"]["fields"]["legalBasis"];
    assert!(kept.get("proposed").is_none(), "{kept}");
    assert_ne!(kept["confirmed"]["factsHash"], "old");
    let (status, answer) = press(json!({ "field": "legalBasis", "action": "UseProposal" })).await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("There is no change waiting for this field any more, so nothing was done. Look at the field again.")
        )
    );

    // A person's own words: checked, then theirs, with nothing of OneUptime AI's beside them.
    let (status, answer) = press(json!({
        "field": "retention", "action": "Write", "value": "x".repeat(101),
    }))
    .await?;
    assert_eq!(
        (status, answer),
        (
            StatusCode::BAD_REQUEST,
            refused("This is longer than the record keeps. Shorten it, then save it again.")
        )
    );
    let (status, answer) = press(json!({
        "field": "dataSubjects", "action": "Write", "value": ["Employees", "Customers"],
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(
        answer["row"]["dataSubjects"],
        json!(["Customers", "Employees"])
    );
    let (status, answer) = press(json!({
        "field": "purpose", "action": "Write", "value": "  Invoices and refunds  ",
    }))
    .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(field_of(&answer["row"], "purpose")?["status"], "Written");
    let after = stored(&platform, store).await?;
    assert_eq!(after["purpose"], "Invoices and refunds");
    assert_eq!(after["dataSubjects"], json!(["Customers", "Employees"]));
    assert!(after["recordDrafts"]["fields"].get("purpose").is_none());
    // Emptied, the field is left for OneUptime AI to draft again.
    let (status, answer) =
        press(json!({ "field": "purpose", "action": "Write", "value": null })).await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored(&platform, store).await?["purpose"], Value::Null);
    assert_eq!(field_of(&answer["row"], "purpose")?["status"], "Empty");
    Ok(())
}

#[tokio::test]
async fn a_member_who_may_edit_only_some_stores_changes_nothing_of_another_s_record() -> TestResult
{
    let Some(platform) = Platform::start(None).await? else {
        return Ok(());
    };
    let label = Uuid::new_v4().to_string();
    let (member, _) = platform
        .member_with(&[
            ("ReadDataStore", &[][..]),
            ("EditDataStore", &[label.clone()][..]),
        ])
        .await?;
    let (theirs, other) = (Uuid::new_v4(), Uuid::new_v4());
    let drafts = r#"{"fields": {"purpose": {"draft": {"value": "Billing", "draftedAt": "t1"}}}}"#;
    platform
        .run(&[
            &format!(
                r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
                   VALUES ('{label}', 1, '{{project}}', 'eu', 'eu', '#000000')"#
            ),
            &format!(
                r#"INSERT INTO "DataStore" ("_id", "version", "projectId", "name", "storeKey", "kind",
                                            "dataCategories", "recordDrafts")
                   VALUES ('{theirs}', 1, '{{project}}', 'eu orders', 'a', 'PostgreSQL', '["Health"]', '{drafts}'),
                          ('{other}', 1, '{{project}}', 'us orders', 'b', 'PostgreSQL', '["Health"]', '{drafts}')"#
            ),
            &format!(
                r#"INSERT INTO "DataStoreLabel" ("dataStoreId", "labelId") VALUES ('{theirs}', '{label}')"#
            ),
        ])
        .await?;
    // The record offers changes - one of its stores is theirs to change - store by store.
    let (status, record) = platform
        .post_api(&member, "/data-security/record-of-processing", json!({}))
        .await?;
    assert_eq!(status, StatusCode::OK, "{record}");
    assert_eq!(record["rows"].as_array().map(Vec::len), Some(2));
    assert_eq!(record["canEdit"], true);
    let one = |store: Uuid| {
        let platform = &platform;
        let member = member.clone();
        async move {
            platform
                .post_api(
                    &member,
                    "/data-security/record-of-processing",
                    json!({ "dataStoreId": store.to_string() }),
                )
                .await
        }
    };
    assert_eq!(one(theirs).await?.1["canEdit"], true);
    assert_eq!(one(other).await?.1["canEdit"], false);
    // A press on the other store's record writes neither its record nor its drafts.
    let before = stored(&platform, other).await?;
    let (status, answer) = platform
        .post_api(
            &member,
            &format!("/data-store/{other}/record-field"),
            json!({ "field": "purpose", "action": "Confirm" }),
        )
        .await?;
    assert_ne!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored(&platform, other).await?, before);
    // On their own store it is done.
    let (status, answer) = platform
        .post_api(
            &member,
            &format!("/data-store/{theirs}/record-field"),
            json!({ "field": "purpose", "action": "Confirm" }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{answer}");
    assert_eq!(stored(&platform, theirs).await?["purpose"], "Billing");
    Ok(())
}
