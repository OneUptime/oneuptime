//! "Test connection" of a vCenter, asked for through the generic CRUD API with the server's
//! hooks: checked like the vCenter it is about to become, the saved vCenter's password used only
//! where it was entered for and never handed back, a few tests at a time, and the probe woken.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_testkit::or_skip;
use serde_json::json;

type TestResult = Res<()>;

#[tokio::test]
async fn a_vcenter_test_uses_the_saved_password_only_where_it_was_entered_for() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let vcenter = ok(api
        .create(
            "vmware-vcenter",
            json!({
                "name": "Lab vCenter",
                "collectionMethod": "Probe",
                "vcenterUrl": "https://vcsa.example.com",
                "vcenterUsername": "oneuptime@vsphere.local",
                "vcenterPassword": "saved-secret",
                "collectionProbeId": probe
            }),
        )
        .await?);
    let vcenter = id_of(&vcenter);
    let path = "vmware-vcenter-connection-test";

    api.refuses_creates(path, &[
        (
            json!({ "vcenterUrl": "http://vcsa.example.com", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe }),
            "Use https://. vCenter serves its API over HTTPS only, and OneUptime never sends a password unencrypted.",
        ),
        (
            json!({ "vcenterUrl": "169.254.169.254", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe }),
            "Loopback, link-local and cloud metadata addresses are never used. Enter vCenter's own host name or IP address.",
        ),
        (
            json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "  ", "vcenterPassword": "p", "probeId": probe }),
            "Enter the vCenter user name, such as oneuptime@vsphere.local.",
        ),
        (
            json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe, "trustedCertificateFingerprint": "abc" }),
            "The trusted certificate fingerprint must be a SHA-256 fingerprint: 64 hexadecimal characters, such as AB:CD:EF:... .",
        ),
        (
            json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "probeId": probe }),
            "Enter the vCenter password.",
        ),
        (
            json!({ "vcenterUrl": "vcsa2.example.com", "vcenterUsername": "a", "probeId": probe, "vmwareVCenterId": vcenter }),
            "Enter the password again: a saved password is only sent to the vCenter address it was entered for.",
        ),
        (
            json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "probeId": other_probe, "vmwareVCenterId": vcenter }),
            "Enter the password again: a saved password is only sent through the probe it was entered for.",
        ),
    ])
    .await?;

    assert!(hints.told(probe, "vmware").await?, "the vCenter's own");
    let created = ok(api
        .create(
            path,
            json!({ "vcenterUrl": "VCSA.example.com/sdk", "vcenterUsername": " admin@vsphere.local ", "probeId": probe, "vmwareVCenterId": vcenter }),
        )
        .await?);
    assert!(created.get("vcenterPassword").is_none(), "{created}");
    // As the probe's claim reads it: the saved password, decrypted.
    let row = api
        .saved("VMwareVCenterConnectionTest", &id_of(&created))
        .await?;
    assert_eq!(row["vcenterUrl"], json!("https://vcsa.example.com"));
    assert_eq!(row["vcenterUsername"], json!("admin@vsphere.local"));
    assert_eq!(row["vcenterPassword"], json!("saved-secret"));
    assert!(hints.told(probe, "vmware").await?);

    // Five tests at a time in a project.
    let typed = json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe });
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
