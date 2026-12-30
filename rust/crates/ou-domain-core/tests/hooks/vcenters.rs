//! How a vCenter's data is collected, set through the generic CRUD API with the server's hooks:
//! its probe collection settings checked and normalized, the server's own columns and the feed
//! following a saved write, the saved password kept where it was entered for, and the probe told.

use crate::api::{id_of, ok, Api, Res};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const PATH: &str = "vmware-vcenter";

/// What the vCenter's feed says of its data collection, oldest first, each with who did it.
async fn feed(api: &Api, vcenter: &str) -> Res<Vec<(String, bool)>> {
    Ok(sqlx::query_as(
        r#"SELECT "feedInfoInMarkdown", "userId" IS NOT NULL FROM "VMwareVCenterFeed"
           WHERE "vmwareVCenterId" = $1 AND "vmwareVCenterFeedEventType" = 'VMwareVCenterUpdated'
             AND "feedInfoInMarkdown" LIKE '%Data collection changed.%'
           ORDER BY "createdAt", "postedAt""#,
    )
    .bind(Uuid::parse_str(vcenter)?)
    .fetch_all(&api.pool)
    .await?)
}

#[tokio::test]
async fn a_vcenter_a_probe_collects_is_checked_named_and_collected_at_once() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let with = |data: Value| {
        let mut whole = json!({
            "collectionMethod": "Probe",
            "vcenterUrl": "vcsa.example.com",
            "vcenterUsername": "oneuptime@vsphere.local",
            "vcenterPassword": "secret",
            "collectionProbeId": probe
        });
        if let (Some(whole), Some(data)) = (whole.as_object_mut(), data.as_object()) {
            whole.extend(data.clone());
        }
        whole
    };
    api.refuses_creates(PATH, &[
        (
            with(json!({ "vcenterUrl": null })),
            "Enter vCenter's address, such as https://vcsa.example.com.",
        ),
        (
            with(json!({ "vcenterUrl": "https://vcsa.example.com/folder" })),
            "Enter only vCenter's address, without a path - such as https://vcsa.example.com.",
        ),
        (
            with(json!({ "vcenterUsername": " " })),
            "Enter the vCenter user name, such as oneuptime@vsphere.local.",
        ),
        (
            with(json!({ "vcenterPassword": "" })),
            "Enter the vCenter password.",
        ),
        (
            with(json!({ "vcenterPassword": "p".repeat(257) })),
            "The vCenter password may be at most 256 characters.",
        ),
        (
            with(json!({ "collectionProbeId": null })),
            "Pick the probe that collects this vCenter: one in a network that can reach vCenter on TCP 443.",
        ),
        (
            with(json!({ "collectionIntervalInMinutes": 61 })),
            "Collect every 1 to 60 minutes, in whole minutes.",
        ),
        (
            json!({ "name": "Agent's", "collectionMethod": "Agent", "vcenterPassword": "secret" }),
            "A password is only saved for a vCenter a probe collects. Set the collection method to Probe, or leave the password out.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            PATH,
            with(json!({ "vcenterUrl": "https://VCSA.example.com/ui/", "vcenterUsername": " oneuptime@vsphere.local " })),
        )
        .await?);
    assert!(created.get("vcenterPassword").is_none(), "{created}");
    let row = api.saved("VMwareVCenter", &id_of(&created)).await?;
    assert_eq!(row["name"], json!("vcsa.example.com"));
    assert_eq!(row["vcenterUrl"], json!("https://vcsa.example.com"));
    assert_eq!(row["vcenterUsername"], json!("oneuptime@vsphere.local"));
    assert_eq!(row["vcenterPassword"], json!("secret"));
    assert_eq!(row["isVCenterPasswordSet"], json!(true));
    assert!(row["vcenterCredentialsUpdatedAt"].is_string(), "{row}");
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(hints.told(probe, "vmware").await?);

    // One registered for the agent names no setting, and nothing waits on a probe.
    let created = ok(api.create(PATH, json!({ "name": "Agent's" })).await?);
    let row = api.saved("VMwareVCenter", &id_of(&created)).await?;
    assert_eq!(row["collectionMethod"], json!("Agent"));
    assert_eq!(row["collectionStatus"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(0));
    Ok(())
}

#[tokio::test]
async fn a_vcenters_saved_password_stays_where_it_was_entered_for() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let certificate = vec!["AB"; 32].join(":");
    let created = ok(api
        .create(
            PATH,
            json!({
                "name": "Lab vCenter",
                "collectionMethod": "Probe",
                "vcenterUrl": "vcsa.example.com",
                "vcenterUsername": "oneuptime@vsphere.local",
                "vcenterPassword": "secret",
                "collectionProbeId": probe
            }),
        )
        .await?);
    let id = id_of(&created);
    assert!(hints.told(probe, "vmware").await?);

    api.refuses_updates(PATH, &id, &[
        (
            json!({ "vcenterUrl": "vcsa2.example.com" }),
            "Enter the password again: a saved password is only sent to the vCenter address it was entered for.",
        ),
        (
            json!({ "vcenterUrl": "vcsa.example.com:8443", "vcenterPassword": "" }),
            "Enter the password again: a saved password is only sent to the vCenter address it was entered for.",
        ),
        (
            json!({ "collectionProbe": { "_id": other_probe } }),
            "Enter the password again: a saved password is only sent through the probe it was entered for.",
        ),
        (
            json!({ "trustedCertificateFingerprint": certificate }),
            "Enter the password again: a saved password is only sent to the certificate that was trusted when it was entered.",
        ),
        (
            json!({ "collectionMethod": "Magic" }),
            "Collection method must be one of Agent, Probe.",
        ),
        (
            json!({ "vcenterUsername": "" }),
            "Enter the vCenter user name, such as oneuptime@vsphere.local.",
        ),
    ])
    .await?;
    let row = api.saved("VMwareVCenter", &id).await?;
    assert_eq!(row["vcenterUrl"], json!("https://vcsa.example.com"));
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(!hints.told(probe, "vmware").await?);
    assert!(feed(&api, &id).await?.is_empty());

    // "Trust this certificate": the one the probe found there, not one an editor chose.
    sqlx::query(
        r#"UPDATE "VMwareVCenter" SET "collectionStatus" = 'Failed', "collectionError" = 'Not trusted.',
             "presentedCertificate" = jsonb_build_object('fingerprint256', $2::text) WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id)?)
    .bind(&certificate)
    .execute(&api.pool)
    .await?;
    ok(api
        .update(
            PATH,
            &id,
            json!({ "trustedCertificateFingerprint": certificate.to_lowercase().replace(':', "") }),
        )
        .await?);
    let row = api.saved("VMwareVCenter", &id).await?;
    assert_eq!(row["trustedCertificateFingerprint"], json!(certificate));
    assert_eq!(row["vcenterPassword"], json!("secret"));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["collectionError"], Value::Null);
    assert_eq!(row["presentedCertificate"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(hints.told(probe, "vmware").await?);

    // Moved with its password typed again: the probe it was moved to is told.
    ok(api
        .update(
            PATH,
            &id,
            json!({ "vcenterUrl": "vcsa2.example.com", "collectionProbeId": other_probe, "vcenterPassword": "new-secret" }),
        )
        .await?);
    let row = api.saved("VMwareVCenter", &id).await?;
    assert_eq!(row["vcenterUrl"], json!("https://vcsa2.example.com"));
    assert_eq!(row["vcenterPassword"], json!("new-secret"));
    assert_eq!(row["collectionSettingsVersion"], json!(3));
    assert!(hints.told(other_probe, "vmware").await?);
    assert!(!hints.told(probe, "vmware").await?);

    // What is no collection setting, or only how often, starts nothing over. With another interval
    // the next collection can be due, so its probe is told.
    ok(api
        .update(PATH, &id, json!({ "description": "The lab's" }))
        .await?);
    assert!(!hints.told(other_probe, "vmware").await?);
    ok(api
        .update(PATH, &id, json!({ "collectionIntervalInMinutes": "5" }))
        .await?);
    let row = api.saved("VMwareVCenter", &id).await?;
    assert_eq!(row["collectionIntervalInMinutes"], json!(5));
    assert_eq!(row["collectionSettingsVersion"], json!(3));
    assert!(hints.told(other_probe, "vmware").await?);

    // Switched to the agent, which has credentials of its own.
    ok(api
        .update(PATH, &id, json!({ "collectionMethod": "Agent" }))
        .await?);
    let row = api.saved("VMwareVCenter", &id).await?;
    assert_eq!(row["vcenterPassword"], Value::Null);
    assert_eq!(row["isVCenterPasswordSet"], json!(false));
    assert_eq!(row["collectionStatus"], Value::Null);
    assert_eq!(row["nextCollectionAt"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(4));
    assert!(!hints.told(other_probe, "vmware").await?);

    let lines = feed(&api, &id).await?;
    assert!(lines.iter().all(|(_, is_by_someone)| *is_by_someone));
    let lines: Vec<&str> = lines.iter().map(|(line, _)| line.as_str()).collect();
    assert_eq!(
        lines,
        [
            format!("🔌 Data collection changed. The certificate with SHA-256 fingerprint `{certificate}` is trusted for it now.").as_str(),
            "🔌 Data collection changed. Its address changed to `https://vcsa2.example.com`. Another probe collects it now. Its vCenter password changed.",
            "🔌 Data collection changed. It is collected every 5 minutes now.",
            "🔌 Data collection changed. Its data now comes from the VMware agent. The saved vCenter password was deleted, and its probe stopped collecting.",
        ]
    );
    Ok(())
}
