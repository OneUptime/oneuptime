//! Hosts a probe collects without an agent, their credential profiles and their "Test
//! connection", written through the generic CRUD API with the server's hooks: settings checked
//! and normalized, the server's own columns following a saved write, the probe told, and no
//! secret handed back.

use crate::api::{id_of, message_of, ok, Api, Res};
use axum::http::StatusCode;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use uuid::Uuid;

type TestResult = Res<()>;

const HOSTS: &str = "host";
const PROFILES: &str = "host-credential-profile";
const TESTS: &str = "host-connection-test";

/// An SSH profile with a private key.
async fn ssh_profile(api: &Api) -> Res<String> {
    let created = ok(api
        .create(
            PROFILES,
            json!({ "name": "Linux", "protocol": "SSH", "username": "ops", "sshPrivateKey": "a-key" }),
        )
        .await?);
    Ok(id_of(&created))
}

#[tokio::test]
async fn a_credential_profile_holds_what_its_protocol_logs_in_with() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    api.refuses_creates(PROFILES, &[
        (json!({ "name": " ", "protocol": "SSH" }), "Credential profile name is required."),
        (
            json!({ "name": "A", "protocol": "ssh" }),
            "Protocol is required (SSH, WinRM, SNMP, or Redfish).",
        ),
        (
            json!({ "name": "A", "protocol": "SSH", "authMethod": "Password", "username": "ops" }),
            "Invalid authentication method.",
        ),
        (
            json!({ "name": "A", "protocol": "SSH", "authMethod": "SnmpV3", "username": "ops" }),
            "Authentication method \"SnmpV3\" is not supported for protocol \"SSH\".",
        ),
        (
            json!({ "name": "A", "protocol": "WinRM", "password": "p" }),
            "Username is required for WinRM authentication.",
        ),
        (
            json!({ "name": "A", "protocol": "SNMP", "username": "ops" }),
            "SNMPv3 authentication protocol is required for this security level.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            PROFILES,
            json!({ "name": " Windows ", "protocol": "WinRM", "username": " admin ", "winRmDomain": " ", "password": "p" }),
        )
        .await?);
    assert!(created.get("password").is_none(), "{created}");
    let id = id_of(&created);
    let row = api.saved("HostCredentialProfile", &id).await?;
    assert_eq!(row["name"], json!("Windows"));
    assert_eq!(row["authMethod"], json!("WinRmNtlm"));
    assert_eq!(row["username"], json!("admin"));
    assert_eq!(row["winRmDomain"], Value::Null);
    assert_eq!(row["password"], json!("p"));
    assert_eq!(row["isPasswordSet"], json!(true));
    assert_eq!(row["isSshPrivateKeySet"], json!(false));
    assert!(row["credentialsUpdatedAt"].is_string(), "{row}");
    api.refuses_updates(
        PROFILES,
        &id,
        &[
            (
                json!({ "password": "" }),
                "Password is required for WinRM authentication.",
            ),
            (
                json!({ "username": " " }),
                "Username is required for WinRM authentication.",
            ),
        ],
    )
    .await?;

    // New credentials resume the hosts their probe halted on the old ones.
    let probe = api.own_probe().await?;
    let host = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier", "collectionMethod",
             "collectionStatus", "collectionErrorMessage", "collectionProbeId", "hostCredentialProfileId", "collectionSettingsVersion")
           VALUES ($1, 1, $2, 'win-1', 'win-1', 'win-1', 'Probe', 'AuthFailed', 'Refused.', $3, $4, 4)"#,
    )
    .bind(host)
    .bind(api.project)
    .bind(probe)
    .bind(Uuid::parse_str(&id)?)
    .execute(&api.pool)
    .await?;
    ok(api
        .update(PROFILES, &id, json!({ "password": "renewed" }))
        .await?);
    let row = api.saved("Host", &host.to_string()).await?;
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["collectionErrorMessage"], Value::Null);
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(5));
    assert!(hints.told(probe, "hostCollection").await?);

    let (status, body) = api.delete(PROFILES, &id).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "\"Windows\" is still used by 1 host. Reassign or switch those host before deleting this credential profile."
    );
    Ok(())
}

#[tokio::test]
async fn a_host_a_probe_collects_is_checked_and_collected_at_once() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let profile = ssh_profile(&api).await?;
    let with = |data: Value| {
        let mut whole = json!({
            "name": "web-01",
            "collectionMethod": "Probe",
            "collectionProtocol": "SSH",
            "collectionAddress": "web-01.internal",
            "collectionProbeId": probe,
            "hostCredentialProfileId": profile,
        });
        if let (Some(whole), Some(data)) = (whole.as_object_mut(), data.as_object()) {
            whole.extend(data.clone());
        }
        whole
    };
    api.refuses_creates(HOSTS, &[
        (
            with(json!({ "collectionProtocol": null })),
            "Collection protocol is required for agentless host monitoring (SSH, WinRM, SNMP, or Redfish).",
        ),
        (
            with(json!({ "collectionAddress": "web 01" })),
            "Host address must not contain spaces or control characters.",
        ),
        (
            with(json!({ "collectionProbeId": null })),
            "A probe is required for agentless host monitoring.",
        ),
        (
            with(json!({ "hostCredentialProfileId": null })),
            "A host credential profile is required for agentless host monitoring.",
        ),
        (
            with(json!({ "collectionProtocol": "WinRM" })),
            "The selected credential profile is for SSH, not WinRM. Pick a WinRM credential profile.",
        ),
        (
            with(json!({ "collectionIntervalInMinutes": 90 })),
            "Collect every 1 to 60\u{a0}minutes, in whole minutes.",
        ),
        (
            with(json!({ "trustedIdentityFingerprint": "MD5:aa" })),
            "Trusted identity fingerprint must be a valid SHA-256 fingerprint (hex pairs like AB:CD:... or OpenSSH SHA256:...).",
        ),
        (
            json!({ "name": "a", "hostIdentifier": "a", "collectionMethod": "Magic" }),
            "Invalid collection method. Choose Collector or Probe.",
        ),
    ])
    .await?;

    let identity = vec!["AB"; 32].join(":");
    let created = ok(api
        .create(
            HOSTS,
            with(json!({
                "collectionAddress": "ssh://Web-01.Internal:2222/",
                "trustedIdentityFingerprint": identity.to_lowercase(),
                "collectionOptions": { "maxProcesses": 900, "other": true },
            })),
        )
        .await?);
    let id = id_of(&created);
    let row = api.saved("Host", &id).await?;
    assert_eq!(row["hostIdentifier"], json!("web-01.internal"));
    assert_eq!(row["collectionAddress"], json!("web-01.internal"));
    assert_eq!(row["collectionPort"], json!(2222));
    assert_eq!(row["collectionUseTls"], json!(false));
    assert_eq!(row["collectionIntervalInMinutes"], json!(1));
    assert_eq!(row["collectionOptions"], json!({ "maxProcesses": 100 }));
    assert_eq!(row["trustedIdentityFingerprint"], json!(identity));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(hints.told(probe, "hostCollection").await?);

    // Another address presents its own host key: the one pinned for the old is not asked of it.
    sqlx::query(
        r#"UPDATE "Host" SET "collectionStatus" = 'Failed', "collectionErrorMessage" = 'Refused.',
             "presentedIdentity" = '{"fingerprint256":"x"}' WHERE "_id" = $1"#,
    )
    .bind(Uuid::parse_str(&id)?)
    .execute(&api.pool)
    .await?;
    ok(api
        .update(
            HOSTS,
            &id,
            json!({ "collectionAddress": "web-02.internal", "collectionProbeId": other_probe }),
        )
        .await?);
    let row = api.saved("Host", &id).await?;
    assert_eq!(row["collectionAddress"], json!("web-02.internal"));
    assert_eq!(row["collectionPort"], json!(2222));
    assert_eq!(row["trustedIdentityFingerprint"], Value::Null);
    assert_eq!(row["presentedIdentity"], Value::Null);
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["collectionErrorMessage"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(hints.told(other_probe, "hostCollection").await?);

    // What is no collection setting starts nothing over.
    ok(api
        .update(HOSTS, &id, json!({ "description": "The web server" }))
        .await?);
    let row = api.saved("Host", &id).await?;
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(!hints.told(other_probe, "hostCollection").await?);

    // Back to its own collector: no probe is due for it.
    ok(api
        .update(HOSTS, &id, json!({ "collectionMethod": "Collector" }))
        .await?);
    let row = api.saved("Host", &id).await?;
    assert_eq!(row["collectionStatus"], Value::Null);
    assert_eq!(row["nextCollectionAt"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(3));
    assert!(!hints.told(other_probe, "hostCollection").await?);
    Ok(())
}

#[tokio::test]
async fn a_host_test_is_filled_in_from_the_saved_host_and_profile() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let profile = ssh_profile(&api).await?;
    api.refuses_creates(TESTS, &[
        (
            json!({ "protocol": "SSH", "address": "web-01" }),
            "Pick a probe to run the connection test.",
        ),
        (
            json!({ "address": "web-01", "probeId": probe }),
            "Protocol is required (SSH, WinRM, SNMP, or Redfish).",
        ),
        (
            json!({ "protocol": "SSH", "address": "root@web-01", "probeId": probe }),
            "Enter only a hostname or IP address (no credentials, path, or query string).",
        ),
        (
            json!({ "protocol": "SSH", "address": "web-01", "probeId": probe, "username": "ops" }),
            "SSH private key is required for SSH key authentication.",
        ),
        (
            json!({ "protocol": "SNMP", "address": "web-01", "probeId": probe, "hostCredentialProfileId": profile }),
            "The selected credential profile is for SSH, not SNMP. Pick a SNMP credential profile.",
        ),
        (
            json!({ "protocol": "SSH", "address": "web-01", "probeId": probe, "hostCredentialProfileId": profile, "trustedIdentityFingerprint": "x" }),
            "Trusted identity fingerprint must be a valid SHA-256 fingerprint (hex pairs like AB:CD:... or OpenSSH SHA256:...).",
        ),
    ])
    .await?;

    let host = id_of(&ok(api
        .create(
            HOSTS,
            json!({
                "name": "web-01",
                "collectionMethod": "Probe",
                "collectionProtocol": "SSH",
                "collectionAddress": "web-01.internal:2222",
                "collectionProbeId": probe,
                "hostCredentialProfileId": profile,
            }),
        )
        .await?));
    assert!(hints.told(probe, "hostCollection").await?, "the host's own");
    // A test of the saved host, as the Settings page asks for it.
    let created = ok(api
        .create(
            TESTS,
            json!({ "hostId": host, "probeId": probe, "protocol": "SSH", "address": "" }),
        )
        .await?);
    let row = api.saved("HostConnectionTest", &id_of(&created)).await?;
    assert_eq!(row["address"], json!("web-01.internal"));
    assert_eq!(row["port"], json!(2222));
    assert_eq!(row["useTls"], json!(false));
    assert_eq!(row["status"], json!("Pending"));
    assert_eq!(row["authMethod"], json!("SshKey"));
    assert_eq!(row["hostCredentialProfileId"], json!(profile));
    assert_eq!(row["sshPrivateKey"], Value::Null);
    assert!(hints.told(probe, "hostCollection").await?);

    // Credentials typed win over the profile's, and are not handed back.
    let typed = json!({ "protocol": "SSH", "address": "web-01", "probeId": probe, "hostCredentialProfileId": profile,
        "authMethod": "SshPassword", "username": " root ", "password": "typed" });
    let created = ok(api.create(TESTS, typed.clone()).await?);
    assert!(created.get("password").is_none(), "{created}");
    let row = api.saved("HostConnectionTest", &id_of(&created)).await?;
    assert_eq!(row["username"], json!("root"));
    assert_eq!(row["password"], json!("typed"));
    assert_eq!(row["port"], json!(22));

    for _ in 0..8 {
        ok(api.create(TESTS, typed.clone()).await?);
    }
    let (status, body) = api.create(TESTS, typed).await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "At most 10 host connection tests may run at once per project. Wait for an active test to finish and try again."
    );
    Ok(())
}
