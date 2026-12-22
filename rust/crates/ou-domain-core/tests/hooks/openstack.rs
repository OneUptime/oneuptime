//! OpenStack clouds, their "Test connection" and their checks from outside, written through the
//! generic CRUD API with the server's hooks: settings checked and normalized, the server's own
//! columns and the cloud's feed following a saved write, the saved credential used only where it
//! was entered for and never handed back, and the probe told.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const CLOUDS: &str = "openstack-cloud";
const TESTS: &str = "openstack-cloud-connection-test";
const CHECKS: &str = "openstack-cloud-check";

/// What the cloud's feed says changed, oldest first.
async fn feed(api: &Api, cloud: &str) -> Res<Vec<String>> {
    Ok(sqlx::query_scalar(
        r#"SELECT "feedInfoInMarkdown" FROM "OpenStackCloudFeed"
           WHERE "openStackCloudId" = $1 AND "openStackCloudFeedEventType" = 'OpenStackCloudUpdated'
             AND "userId" IS NOT NULL AND "feedInfoInMarkdown" LIKE '%changed%'
           ORDER BY "createdAt", "postedAt""#,
    )
    .bind(Uuid::parse_str(cloud)?)
    .fetch_all(&api.pool)
    .await?)
}

/// `whole` with what `data` sets.
fn with(mut whole: Value, data: Value) -> Value {
    if let (Some(whole), Some(data)) = (whole.as_object_mut(), data.as_object()) {
        whole.extend(data.clone());
    }
    whole
}

/// A cloud `probe` collects with an application credential.
fn collected_by(probe: Uuid) -> Value {
    json!({
        "name": "Lab",
        "collectionMethod": "Probe",
        "authUrl": "https://keystone.example.com:5000/v3",
        "applicationCredentialId": "app-id",
        "credentialSecret": "app-secret",
        "collectionRegions": ["RegionOne"],
        "collectionProbeId": probe,
    })
}

#[tokio::test]
async fn a_cloud_a_probe_collects_is_checked_named_and_collected_at_once() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let cloud = |data: Value| with(collected_by(probe), data);
    api.refuses_creates(CLOUDS, &[
        (
            cloud(json!({ "authUrl": "http://keystone.example.com:5000" })),
            "Use https://. OneUptime never sends a credential or a token unencrypted. For a cloud whose APIs only speak plain HTTP, turn on TLS, or use the OpenStack agent, which runs beside it.",
        ),
        (
            cloud(json!({ "credentialSecret": "" })),
            "Enter an application credential's ID and secret.",
        ),
        (
            cloud(json!({ "applicationCredentialId": "", "keystoneUsername": "ops" })),
            "A user name and password also need the project they log in to.",
        ),
        (
            cloud(json!({ "collectionRegions": [] })),
            "Pick the regions to read. The connection test lists the ones the catalog names.",
        ),
        (
            cloud(json!({ "collectionProbeId": null })),
            "Pick the probe that collects this cloud: one in a network that can reach its APIs.",
        ),
        (
            cloud(json!({ "endpointInterface": "private" })),
            "The endpoint interface is public, internal or admin.",
        ),
        (
            cloud(json!({ "collectionOptions": { "swiftReconAddresses": ["10.0.0.5"] } })),
            "Name each of Swift's storage servers as a host and port, such as 10.0.0.5:6200.",
        ),
        (
            json!({ "name": "Agent's", "collectionMethod": "Agent", "credentialSecret": "s" }),
            "A credential is only saved for a cloud a probe collects. Set the collection method to Probe, or leave the credential out.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            CLOUDS,
            cloud(json!({
                "name": " ",
                "authUrl": "Cloud.example.com/identity/v3/",
                "collectionRegions": " RegionOne, RegionTwo ,RegionOne",
                "collectionOptions": { "collectPorts": true, "other": 1 },
            })),
        )
        .await?);
    assert!(created.get("credentialSecret").is_none(), "{created}");
    let row = api.saved("OpenStackCloud", &id_of(&created)).await?;
    assert_eq!(row["name"], json!("cloud.example.com"));
    assert_eq!(row["authUrl"], json!("https://cloud.example.com/identity"));
    assert_eq!(row["collectionRegions"], json!(["RegionOne", "RegionTwo"]));
    assert_eq!(row["collectionOptions"], json!({ "collectPorts": true }));
    assert_eq!(row["credentialKind"], json!("applicationCredential"));
    assert_eq!(row["credentialSecret"], json!("app-secret"));
    assert_eq!(row["isCredentialSet"], json!(true));
    assert!(row["credentialsUpdatedAt"].is_string(), "{row}");
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(hints.told(probe, "openStackWork").await?);
    Ok(())
}

#[tokio::test]
async fn a_clouds_saved_credential_stays_where_it_was_entered_for() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let found = vec!["AB"; 32].join(":");
    let id = id_of(&ok(api.create(CLOUDS, collected_by(probe)).await?));
    assert!(hints.told(probe, "openStackWork").await?);

    api.refuses_updates(CLOUDS, &id, &[
        (
            json!({ "authUrl": "https://keystone.example.com:5000/other" }),
            "Enter the credential again: a saved credential is only sent to the Keystone it was entered for.",
        ),
        (
            json!({ "collectionProbeId": other_probe, "credentialSecret": "" }),
            "Enter the credential again: a saved credential is only sent through the probe it was entered for.",
        ),
        (
            json!({ "trustedCertificateFingerprints": [found] }),
            "Enter the credential again: a saved credential is only sent to the certificates that were trusted when it was entered.",
        ),
        (
            json!({ "applicationCredentialId": "another-id" }),
            "Enter the credential's secret again: a saved one only goes with the credential it was entered for.",
        ),
        (
            json!({ "instanceMetricsOptions": { "mode": "some" } }),
            "Choose automatic, all, selected or off.",
        ),
    ])
    .await?;
    let row = api.saved("OpenStackCloud", &id).await?;
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(!hints.told(probe, "openStackWork").await?);

    // "Trust this certificate": the one the probe found there.
    sqlx::query(
        r#"UPDATE "OpenStackCloud" SET "collectionStatus" = 'Failed', "collectionError" = 'Not trusted.',
             "presentedCertificate" = jsonb_build_object('fingerprint256', $2::text) WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id)?)
    .bind(&found)
    .execute(&api.pool)
    .await?;
    ok(api
        .update(
            CLOUDS,
            &id,
            json!({ "trustedCertificateFingerprints": [found] }),
        )
        .await?);
    let row = api.saved("OpenStackCloud", &id).await?;
    assert_eq!(row["credentialSecret"], json!("app-secret"));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["presentedCertificate"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(hints.told(probe, "openStackWork").await?);

    // A user and password instead: what named the application credential is cleared.
    ok(api
        .update(
            CLOUDS,
            &id,
            json!({ "applicationCredentialId": "", "keystoneUsername": " ops ", "projectName": "admin", "credentialSecret": "pw", "collectionProbeId": other_probe }),
        )
        .await?);
    let row = api.saved("OpenStackCloud", &id).await?;
    assert_eq!(row["credentialKind"], json!("password"));
    assert_eq!(row["applicationCredentialId"], Value::Null);
    assert_eq!(row["keystoneUsername"], json!("ops"));
    assert_eq!(row["userDomainName"], json!("Default"));
    assert_eq!(row["credentialSecret"], json!("pw"));
    assert!(hints.told(other_probe, "openStackWork").await?);

    // The form again, unchanged but for the interval: nothing is collected again.
    ok(api
        .update(
            CLOUDS,
            &id,
            json!({ "applicationCredentialId": "", "keystoneUsername": "ops", "credentialSecret": "", "collectionRegions": ["RegionOne"], "collectionIntervalInMinutes": 10 }),
        )
        .await?);
    let row = api.saved("OpenStackCloud", &id).await?;
    assert_eq!(row["collectionSettingsVersion"], json!(3));
    assert!(!hints.told(other_probe, "openStackWork").await?);

    ok(api
        .update(CLOUDS, &id, json!({ "collectionMethod": "Agent" }))
        .await?);
    let row = api.saved("OpenStackCloud", &id).await?;
    assert_eq!(row["credentialSecret"], Value::Null);
    assert_eq!(row["isCredentialSet"], json!(false));
    assert_eq!(row["nextCollectionAt"], Value::Null);

    assert_eq!(
        feed(&api, &id).await?,
        [
            "🔌 Data collection changed. The certificates trusted for it changed. It trusts 1 now.",
            "🔌 Data collection changed. Another probe collects it now. Its OpenStack credential changed.",
            "🔌 Data collection changed. It is collected every 10 minutes now.",
            "🔌 Data collection changed. Its data now comes from the OpenStack agent. The saved credential was deleted, and its probe stopped collecting.",
        ]
    );
    Ok(())
}

#[tokio::test]
async fn a_cloud_test_uses_the_saved_credential_only_where_it_was_entered_for() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let cloud = id_of(&ok(api.create(CLOUDS, collected_by(probe)).await?));
    assert!(hints.told(probe, "openStackWork").await?, "the cloud's own");
    let keystone = "https://keystone.example.com:5000/v3";

    api.refuses_creates(TESTS, &[
        (
            json!({ "authUrl": "", "credentialSecret": "s", "applicationCredentialId": "a", "probeId": probe }),
            "Enter Keystone's address, such as https://keystone.example.com:5000/v3.",
        ),
        (
            json!({ "authUrl": keystone, "credentialSecret": "s", "applicationCredentialId": "a" }),
            "Pick the probe to test from: one in a network that can reach the cloud's APIs.",
        ),
        (
            json!({ "authUrl": keystone, "applicationCredentialId": "a", "probeId": probe }),
            "Enter an application credential's ID and secret.",
        ),
        (
            json!({ "authUrl": keystone, "credentialSecret": "s", "probeId": probe }),
            "An application credential needs both its ID and its secret.",
        ),
        (
            json!({ "authUrl": "https://elsewhere.example.com", "probeId": probe, "openStackCloudId": cloud }),
            "Enter the credential again: a saved credential is only sent to the Keystone it was entered for.",
        ),
        (
            json!({ "authUrl": keystone, "probeId": other_probe, "openStackCloudId": cloud }),
            "Enter the credential again: a saved credential is only sent through the probe it was entered for.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            TESTS,
            json!({ "authUrl": "Keystone.example.com:5000", "probeId": probe, "openStackCloudId": cloud }),
        )
        .await?);
    assert!(created.get("credentialSecret").is_none(), "{created}");
    let row = api
        .saved("OpenStackCloudConnectionTest", &id_of(&created))
        .await?;
    assert_eq!(row["authUrl"], json!("https://keystone.example.com:5000"));
    assert_eq!(row["endpointInterface"], json!("public"));
    assert_eq!(row["collectionRegions"], json!([]));
    assert_eq!(row["credentialKind"], json!("applicationCredential"));
    assert_eq!(row["applicationCredentialId"], json!("app-id"));
    assert_eq!(row["credentialSecret"], json!("app-secret"));
    assert!(hints.told(probe, "openStackWork").await?);

    // A secret typed for the saved credential is that credential's, wherever it is tested.
    let created = ok(api
        .create(
            TESTS,
            json!({ "authUrl": "https://elsewhere.example.com", "credentialSecret": "typed", "probeId": other_probe, "openStackCloudId": cloud }),
        )
        .await?);
    let row = api
        .saved("OpenStackCloudConnectionTest", &id_of(&created))
        .await?;
    assert_eq!(row["applicationCredentialId"], json!("app-id"));
    assert_eq!(row["credentialSecret"], json!("typed"));
    Ok(())
}

#[tokio::test]
async fn a_clouds_checks_are_held_to_its_connection_and_recorded() -> TestResult {
    let (api, _) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let cloud = id_of(&ok(api.create(CLOUDS, collected_by(probe)).await?));
    let agents = id_of(&ok(api
        .create(CLOUDS, json!({ "name": "Agent's" }))
        .await?));

    api.refuses_creates(CHECKS, &[
        (
            json!({ "openStackCloudId": agents, "isApiCheckEnabled": true }),
            "Give these checks Keystone's address and a credential: this cloud's agent has them, and no probe does.",
        ),
        (
            json!({ "openStackCloudId": cloud, "isLifecycleCheckEnabled": true }),
            "Give the lifecycle check a credential of its own, on a project it has to itself. It writes, so it never uses the one that collects this cloud.",
        ),
        (
            json!({ "openStackCloudId": cloud, "apiCheckIntervalInMinutes": 3 }),
            "Run the API checks every 1, 2, 5 minutes.",
        ),
    ])
    .await?;

    // One click on a cloud a probe already collects.
    let check = id_of(&ok(api
        .create(
            CHECKS,
            json!({ "openStackCloudId": cloud, "isApiCheckEnabled": true }),
        )
        .await?));
    let row = api.saved("OpenStackCloudCheck", &check).await?;
    assert!(row["nextApiCheckAt"].is_string(), "{row}");
    assert_eq!(row["isCredentialSet"], json!(false));
    assert_eq!(row["settingsVersion"], json!(1));
    let (status, body) = api
        .create(CHECKS, json!({ "openStackCloudId": cloud }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "This OpenStack cloud has its checks already."
    );

    ok(api
        .update(
            CHECKS,
            &check,
            json!({
                "isLifecycleCheckEnabled": true,
                "applicationCredentialId": "canary-id",
                "credentialSecret": "canary-secret",
                "lifecycleProjectName": " canary ",
                "lifecycleCheckOptions": { "flavor": " m1.tiny ", "image": "" },
            }),
        )
        .await?);
    let row = api.saved("OpenStackCloudCheck", &check).await?;
    assert_eq!(row["credentialSecret"], json!("canary-secret"));
    assert_eq!(row["isCredentialSet"], json!(true));
    assert_eq!(row["lifecycleProjectName"], json!("canary"));
    assert_eq!(row["lifecycleCheckOptions"], json!({ "flavor": "m1.tiny" }));
    assert!(row["nextLifecycleCheckAt"].is_string(), "{row}");
    assert_eq!(
        row["credentialBinding"],
        json!({
            "endpointKey": "keystone.example.com:5000",
            "probeId": probe,
            "trustedCertificateFingerprints": [],
        })
    );
    assert_eq!(row["settingsVersion"], json!(2));

    api.refuses_updates(CHECKS, &check, &[
        (
            json!({ "authUrl": "https://elsewhere.example.com" }),
            "Enter the credential again: a saved credential is only sent to the Keystone it was entered for.",
        ),
        (
            json!({ "applicationCredentialId": "another-id" }),
            "Enter the credential's secret again: a saved one only goes with the credential it was entered for.",
        ),
    ])
    .await?;

    // Turned off before it ever ran: the secret goes with the last check that needed it.
    ok(api
        .update(CHECKS, &check, json!({ "isApiCheckEnabled": false }))
        .await?);
    let row = api.saved("OpenStackCloudCheck", &check).await?;
    assert_eq!(row["isLifecycleCheckEnabled"], json!(false));
    assert_eq!(row["credentialSecret"], Value::Null);
    assert_eq!(row["isCredentialSet"], json!(false));
    assert_eq!(row["credentialBinding"], Value::Null);

    assert_eq!(
        feed(&api, &cloud).await?,
        [
            "**Checks from outside changed:** API checks were turned on.",
            "**Checks from outside changed:** the credential was changed; the lifecycle check was turned on.",
            "**Checks from outside changed:** API checks were turned off; the lifecycle check was turned off.",
        ]
    );
    Ok(())
}
