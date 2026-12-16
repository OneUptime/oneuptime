//! "Test connection" of the infrastructure kinds, asked for through the generic CRUD API with the
//! server's hooks: a vCenter test is checked like the vCenter it is about to become and may use
//! the saved vCenter's password only where it was entered for; every kind's tests are capped
//! per project, wake their probe, and never hand a secret back.

use crate::api::{id_of, message_of, Api, Res};
use axum::http::StatusCode;
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_hooks::register_infra_hooks;
use ou_testkit::or_skip;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

async fn own_probe(api: &Api) -> Res<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "key", "name", "slug", "probeVersion", "projectId", "isGlobalProbe", "version")
           VALUES ($1, $2, 'Probe', $3, '1.0.0', $4, false, 1)"#,
    )
    .bind(id)
    .bind(format!("key-{id}"))
    .bind(format!("probe-{id}"))
    .bind(api.project)
    .execute(&api.pool)
    .await?;
    Ok(id)
}

async fn hint(cache: &LocalCacheBackend, probe: Uuid) -> Res<Value> {
    let raw = cache
        .get(&format!("probe-pending-work:{probe}"))
        .await?
        .unwrap_or_default();
    Ok(serde_json::from_str(&raw).unwrap_or(Value::Null))
}

#[tokio::test]
async fn a_vcenter_test_uses_the_saved_password_only_where_it_was_entered_for() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(64));
    let hooks_cache: Arc<dyn CacheBackend> = cache.clone();
    let api = or_skip!(
        Api::start(move |registry| register_infra_hooks(registry, Some(hooks_cache))).await?
    );
    let probe = own_probe(&api).await?;
    let other_probe = own_probe(&api).await?;
    let (status, vcenter) = api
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
        .await?;
    assert_eq!(status, StatusCode::OK, "{vcenter}");
    let vcenter = Uuid::parse_str(&id_of(&vcenter))?;
    sqlx::query(r#"UPDATE "VMwareVCenter" SET "isVCenterPasswordSet" = true WHERE "_id" = $1"#)
        .bind(vcenter)
        .execute(&api.pool)
        .await?;
    let path = "vmware-vcenter-connection-test";

    for (data, message) in [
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
    ] {
        let (status, body) = api.create(path, data.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{data}: {body}");
        assert_eq!(message_of(&body), message, "{data}");
    }

    let (status, created) = api
        .create(
            path,
            json!({ "vcenterUrl": "VCSA.example.com/sdk", "vcenterUsername": " admin@vsphere.local ", "probeId": probe, "vmwareVCenterId": vcenter }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert!(created.get("vcenterPassword").is_none(), "{created}");
    let test = Uuid::parse_str(&id_of(&created))?;
    // Read back as the probe's claim reads it: the saved password, decrypted.
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let table = find_table("VMwareVCenterConnectionTest").ok_or("no table")?;
    let row = service
        .find_one_by_id(table, test, None, &InteractionProps::root())
        .await?
        .ok_or("the test was not saved")?;
    assert_eq!(row["vcenterUrl"], json!("https://vcsa.example.com"));
    assert_eq!(row["vcenterUsername"], json!("admin@vsphere.local"));
    assert_eq!(row["vcenterPassword"], json!("saved-secret"));
    assert_eq!(hint(&cache, probe).await?["flags"]["vmware"], json!(true));

    // Five tests at a time in a project.
    for _ in 0..4 {
        let (status, body) = api
            .create(path, json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe }))
            .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
    }
    let (status, body) = api
        .create(path, json!({ "vcenterUrl": "vcsa.example.com", "vcenterUsername": "a", "vcenterPassword": "p", "probeId": probe }))
        .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
    assert_eq!(
        message_of(&body),
        "Several connection tests are still running in this project. Wait for them to finish, then test again."
    );
    Ok(())
}

#[tokio::test]
async fn a_storage_array_test_wakes_its_probe_and_hands_back_no_password() -> TestResult {
    let cache = Arc::new(LocalCacheBackend::new(64));
    let hooks_cache: Arc<dyn CacheBackend> = cache.clone();
    let api = or_skip!(
        Api::start(move |registry| register_infra_hooks(registry, Some(hooks_cache))).await?
    );
    let probe = own_probe(&api).await?;
    let path = "storage-array-connection-test";
    let (status, created) = api
        .create(
            path,
            json!({ "storageSystem": "dell.powermax", "address": "https://unisphere.example.com:8443", "username": "monitor", "password": "secret", "probeId": probe }),
        )
        .await?;
    assert_eq!(status, StatusCode::OK, "{created}");
    assert!(created.get("password").is_none(), "{created}");
    assert_eq!(
        hint(&cache, probe).await?["flags"]["storageArray"],
        json!(true)
    );
    Ok(())
}
