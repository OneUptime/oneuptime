//! Storage array connections and their tests, written through the generic CRUD API with the
//! server's hooks: settings checked and normalized, the server's own columns following a saved
//! write, the saved password bound to the address, probe and certificate it was entered for,
//! and the probe woken.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

#[tokio::test]
async fn a_storage_array_connection_is_checked_and_collected_again_after_an_edit() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let path = "storage-array-connection";

    api.refuses_creates(path, &[
        (
            json!({ "storageSystem": "netapp", "address": "a.example.com", "username": "u", "password": "p", "collectionProbeId": probe }),
            "Storage platform must be one of dell.powermax, hpe.3par, hpe.nimble.",
        ),
        (
            json!({ "address": "http://unisphere.example.com", "username": "u", "password": "p", "collectionProbeId": probe }),
            "Use https://. The server's API is served over HTTPS, and OneUptime never sends a password unencrypted.",
        ),
        (
            json!({ "username": "u", "password": "p", "collectionProbeId": probe }),
            "Enter the address of Unisphere for PowerMax, such as https://unisphere.example.com:8443.",
        ),
        (
            json!({ "storageSystem": "hpe.nimble", "address": "nimble.example.com", "username": "  ", "password": "p", "collectionProbeId": probe }),
            "Enter the user name.",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "u", "collectionProbeId": probe }),
            "Enter the password.",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "u", "password": "p" }),
            "Pick the probe that reads this server: one in a network that reaches it on TCP 8443.",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "u", "password": "p", "collectionProbeId": probe, "collectionIntervalInMinutes": 2 }),
            "Collect every 5 to 10\u{a0}minutes, in whole minutes.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            path,
            json!({ "address": "Unisphere.Example.com/univmax/", "username": " monitor ", "password": "secret", "collectionProbeId": probe }),
        )
        .await?);
    assert!(created.get("password").is_none(), "{created}");
    let id = id_of(&created);
    let row = api.saved("StorageArrayConnection", &id).await?;
    assert_eq!(row["name"], json!("unisphere.example.com"));
    assert_eq!(row["address"], json!("https://unisphere.example.com:8443"));
    assert_eq!(row["username"], json!("monitor"));
    assert_eq!(row["password"], json!("secret"));
    assert_eq!(row["storageSystem"], json!("dell.powermax"));
    assert_eq!(row["collectionIntervalInMinutes"], json!(5));
    assert_eq!(row["isPasswordSet"], json!(true));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert!(row["credentialsUpdatedAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(hints.told(probe, "storageArray").await?);

    // The platform is set when it is made; a saved password stays with its address and probe.
    api.refuses_updates(path, &id, &[
        (
            json!({ "storageSystem": "hpe.3par" }),
            "A connection's platform is set when it is made. Connect a new one for another platform.",
        ),
        (
            json!({ "address": "other.example.com" }),
            "Enter the password again: a saved password is only sent to the address it was entered for.",
        ),
        (
            json!({ "collectionProbeId": other_probe, "password": "" }),
            "Enter the password again: a saved password is only sent through the probe it was entered for.",
        ),
        (
            json!({ "trustedCertificateFingerprint": "AB".repeat(32) }),
            "Enter the password again: a saved password is only sent to the certificate that was trusted when it was entered.",
        ),
    ])
    .await?;

    // What is not a setting changes nothing the probe reads.
    ok(api
        .update(path, &id, json!({ "description": "Lab Unisphere" }))
        .await?);
    let row = api.saved("StorageArrayConnection", &id).await?;
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(!hints.told(probe, "storageArray").await?);

    // Moved with its password typed again: collected again at once, through the new probe.
    sqlx::query(
        r#"UPDATE "StorageArrayConnection" SET "collectionStatus" = 'Failed', "collectionError" = 'Refused.' WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id)?)
    .execute(&api.pool)
    .await?;
    ok(api
        .update(
            path,
            &id,
            json!({ "address": "https://other.example.com:9443", "collectionProbeId": other_probe, "password": "new-secret" }),
        )
        .await?);
    let row = api.saved("StorageArrayConnection", &id).await?;
    assert_eq!(row["address"], json!("https://other.example.com:9443"));
    assert_eq!(row["password"], json!("new-secret"));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["collectionError"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(hints.told(other_probe, "storageArray").await?);
    Ok(())
}

#[tokio::test]
async fn a_storage_array_test_uses_the_saved_password_only_where_it_was_entered_for() -> TestResult
{
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let connection = ok(api
        .create(
            "storage-array-connection",
            json!({ "address": "unisphere.example.com", "username": "monitor", "password": "saved-secret", "collectionProbeId": probe }),
        )
        .await?);
    let connection = id_of(&connection);
    assert!(
        hints.told(probe, "storageArray").await?,
        "the connection's own"
    );
    let path = "storage-array-connection-test";

    api.refuses_creates(path, &[
        (
            json!({ "address": "unisphere.example.com", "username": "a", "password": "p" }),
            "Pick the probe to test from: one in a network that reaches Unisphere on TCP 8443.",
        ),
        (
            json!({ "storageSystem": "hpe.3par", "address": "alletra.example.com", "username": " ", "password": "p", "probeId": probe }),
            "Enter the user name.",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "a", "password": "p", "probeId": probe, "trustedCertificateFingerprint": "abc" }),
            "The trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "a", "probeId": probe }),
            "Enter the password.",
        ),
        (
            json!({ "storageSystem": "hpe.nimble", "address": "nimble.example.com", "username": "a", "probeId": probe, "storageArrayConnectionId": connection }),
            "The test is for another platform than the connection.",
        ),
        (
            json!({ "address": "other.example.com", "username": "a", "probeId": probe, "storageArrayConnectionId": connection }),
            "Enter the password again: a saved password is only sent to the address it was entered for.",
        ),
        (
            json!({ "address": "unisphere.example.com", "username": "a", "probeId": other_probe, "storageArrayConnectionId": connection }),
            "Enter the password again: a saved password is only sent through the probe it was entered for.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            path,
            json!({ "address": "https://UNISPHERE.example.com:8443/univmax", "username": " monitor ", "probeId": probe, "storageArrayConnectionId": connection }),
        )
        .await?);
    assert!(created.get("password").is_none(), "{created}");
    let row = api
        .saved("StorageArrayConnectionTest", &id_of(&created))
        .await?;
    assert_eq!(row["address"], json!("https://unisphere.example.com:8443"));
    assert_eq!(row["username"], json!("monitor"));
    assert_eq!(row["password"], json!("saved-secret"));
    assert_eq!(row["status"], json!("Pending"));
    assert!(hints.told(probe, "storageArray").await?);

    // Five tests at a time in a project.
    let typed = json!({ "address": "unisphere.example.com", "username": "a", "password": "p", "probeId": probe });
    for _ in 0..4 {
        ok(api.create(path, typed.clone()).await?);
    }
    let (status, body) = api.create(path, typed).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "Several connection tests are still running in this project. Wait for them to finish, then test again."
    );
    Ok(())
}
