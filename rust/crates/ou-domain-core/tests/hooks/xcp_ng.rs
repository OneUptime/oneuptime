//! XCP-ng connections and their "Test connection", written through the generic CRUD API with the
//! server's hooks: checked as what each reads, the server's own columns following a saved write,
//! the saved secrets used only where they were entered for, none handed back, and the probe told.

use crate::api::{id_of, ok, Api, Res};
use chrono::{TimeDelta, Utc};
use ou_cache::LocalCacheBackend;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_testkit::or_skip;
use ou_workers::consumers::probe_ingest_queues::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Res<()>;

#[tokio::test]
async fn an_xcp_ng_test_is_checked_as_what_it_reads_and_uses_saved_secrets_where_they_belong(
) -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let connection = ok(api
        .create(
            "xcp-ng-connection",
            json!({
                "name": "Lab XO",
                "connectionType": "XenOrchestra",
                "address": "https://xo.example.com",
                "openMetricsSecret": "saved-secret",
                "apiToken": "saved-token",
                "collectionProbeId": probe
            }),
        )
        .await?);
    let connection = id_of(&connection);
    assert!(hints.told(probe, "xcpNg").await?, "the connection's own");
    let path = "xcp-ng-connection-test";

    api.refuses_creates(path, &[
        (
            json!({ "connectionType": "Vapi", "address": "xo.example.com", "openMetricsSecret": "s", "probeId": probe }),
            "Say what is tested: connectionType is one of XenOrchestra, Xapi.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "http://xo.example.com", "openMetricsSecret": "s", "probeId": probe }),
            "Use https://. A probe reads XCP-ng over HTTPS only, and OneUptime never sends a secret unencrypted.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10/v6", "password": "p", "username": "root", "probeId": probe }),
            "Enter only the pool master's address, without a path - such as https://10.0.0.10.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com", "openMetricsSecret": "s" }),
            "Pick the probe to test from: one in a network that reaches the address on its HTTPS port.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "password": "p", "probeId": probe }),
            "Enter the XAPI user name: root, or an Active Directory user with the read-only role.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "username": "root", "probeId": probe }),
            "Enter the XAPI password.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com", "probeId": probe }),
            "Enter the OpenMetrics plugin's secret, from Settings, then Plugins, then openmetrics in Xen Orchestra.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "xo.example.com", "username": "root", "probeId": probe, "xcpNgConnectionId": connection }),
            "Test the connection as what it reads: a Xen Orchestra, or a pool's XAPI.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo2.example.com", "probeId": probe, "xcpNgConnectionId": connection }),
            "Enter the OpenMetrics secret again: a saved secret is only sent to the address it was entered for.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com", "probeId": other_probe, "xcpNgConnectionId": connection }),
            "Enter the OpenMetrics secret again: a saved secret is only sent through the probe it was entered for.",
        ),
    ])
    .await?;

    // A test of the saved connection, at its address through its probe, uses its secrets.
    let created = ok(api
        .create(
            path,
            json!({ "connectionType": "XenOrchestra", "address": "XO.example.com/v6/", "username": "ignored", "password": "ignored", "probeId": probe, "xcpNgConnectionId": connection }),
        )
        .await?);
    for column in ["openMetricsSecret", "apiToken", "password"] {
        assert!(created.get(column).is_none(), "{column}: {created}");
    }
    let row = api.saved("XcpNgConnectionTest", &id_of(&created)).await?;
    assert_eq!(row["address"], json!("https://xo.example.com"));
    assert_eq!(row["openMetricsSecret"], json!("saved-secret"));
    assert_eq!(row["apiToken"], json!("saved-token"));
    assert_eq!(row["username"], Value::Null);
    assert_eq!(row["password"], Value::Null);
    assert!(hints.told(probe, "xcpNg").await?);

    // A test that brings its own secret may go elsewhere.
    ok(api
        .create(
            path,
            json!({ "connectionType": "XenOrchestra", "address": "xo2.example.com", "openMetricsSecret": " typed ", "probeId": other_probe, "xcpNgConnectionId": connection }),
        )
        .await?);
    Ok(())
}

const CONNECTIONS: &str = "xcp-ng-connection";

/// Xen Orchestra refuses an expired token like a wrong one. When the saved one expires is known, so
/// a test that uses it says which it is. A token typed into the form is another one.
#[tokio::test]
async fn an_xcp_ng_test_with_the_saved_api_token_says_that_it_expired() -> TestResult {
    let (api, _) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let connection = json!({
        "name": "Lab XO", "connectionType": "XenOrchestra", "address": "https://xo.example.com",
        "openMetricsSecret": "saved-secret", "apiToken": "saved-token", "collectionProbeId": probe,
    });
    let connection = id_of(&ok(api.create(CONNECTIONS, connection).await?));
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(LocalCacheBackend::new(16));
    let deps = ExecutorDeps::new(api.pool.clone(), Arc::new(service), cache);
    let ingest = ProbeIngestQueueConsumer::new(deps, ProbeIngestQueueKind::XcpNgTest);

    for (expires_in_days, typed, code) in [
        (-1, Value::Null, "TokenExpired"),
        (-1, json!("typed-token"), "TokenRejected"),
        (1, Value::Null, "TokenRejected"),
    ] {
        sqlx::query(r#"UPDATE "XcpNgConnection" SET "apiTokenExpiresAt" = $1"#)
            .bind(Utc::now() + TimeDelta::days(expires_in_days))
            .execute(&api.pool)
            .await?;
        let test = json!({
            "connectionType": "XenOrchestra", "address": "xo.example.com", "apiToken": typed,
            "probeId": probe, "xcpNgConnectionId": connection,
        });
        let test = id_of(&ok(api.create("xcp-ng-connection-test", test).await?));
        let result = json!({
            "xcpNgConnectionTestId": test, "status": "Succeeded",
            "summary": {
                "warnings": [],
                "apiToken": { "errorCode": "TokenRejected", "errorMessage": "Refused." },
            },
        });
        ingest
            .process_payload(&json!({ "probeId": probe, "result": result }))
            .await?;
        let row = api.saved("XcpNgConnectionTest", &test).await?;
        assert_eq!(row["status"], "Succeeded");
        assert_eq!(row["summary"]["warnings"], json!([]));
        let token = &row["summary"]["apiToken"];
        assert_eq!(token["errorCode"], code, "{expires_in_days}, {typed}");
        let is_as_found = token["errorMessage"] == "Refused.";
        assert_eq!(is_as_found, code == "TokenRejected", "{token}");
    }
    Ok(())
}

#[tokio::test]
async fn an_xcp_ng_connection_takes_the_secrets_of_what_it_reads() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    api.refuses_creates(CONNECTIONS, &[
        (
            json!({ "connectionType": "Vapi", "address": "xo.example.com", "openMetricsSecret": "s", "collectionProbeId": probe }),
            "Say what the connection reads: connectionType is one of XenOrchestra, Xapi.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com/backup", "openMetricsSecret": "s", "collectionProbeId": probe }),
            "Enter only Xen Orchestra's address, without a path - such as https://xo.example.com.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com", "openMetricsSecret": "s", "username": "root", "collectionProbeId": probe }),
            "A Xen Orchestra connection takes no XAPI account: leave the user name and password out.",
        ),
        (
            json!({ "connectionType": "XenOrchestra", "address": "xo.example.com", "collectionProbeId": probe }),
            "Enter the OpenMetrics plugin's secret, from Settings, then Plugins, then openmetrics in Xen Orchestra.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "username": "root", "password": "p", "apiToken": "t", "collectionProbeId": probe }),
            "An XAPI connection takes no Xen Orchestra secret: leave the OpenMetrics secret and the API token out.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "password": "p", "collectionProbeId": probe }),
            "Enter the XAPI user name: root, or an Active Directory user with the read-only role.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "username": "root", "password": "p" }),
            "Pick the probe that reads this connection: one in a network that reaches it on its HTTPS port.",
        ),
        (
            json!({ "connectionType": "Xapi", "address": "10.0.0.10", "username": "root", "password": "p", "collectionProbeId": probe, "collectionIntervalInMinutes": 0 }),
            "Collect every 1 to 60\u{a0}minutes, in whole minutes.",
        ),
    ])
    .await?;

    let created = ok(api
        .create(
            CONNECTIONS,
            json!({ "connectionType": "Xapi", "address": "XCP-01.example.com/", "username": " root ", "password": " p ", "collectionProbeId": probe }),
        )
        .await?);
    assert!(created.get("password").is_none(), "{created}");
    let row = api.saved("XcpNgConnection", &id_of(&created)).await?;
    assert_eq!(row["name"], json!("xcp-01.example.com"));
    assert_eq!(row["address"], json!("https://xcp-01.example.com"));
    assert_eq!(row["username"], json!("root"));
    // A password's spaces are its own.
    assert_eq!(row["password"], json!(" p "));
    assert_eq!(row["isPasswordSet"], json!(true));
    assert_eq!(row["isOpenMetricsSecretSet"], json!(false));
    assert_eq!(row["isApiTokenSet"], json!(false));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert!(row["nextCollectionAt"].is_string(), "{row}");
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(hints.told(probe, "xcpNg").await?);
    Ok(())
}

#[tokio::test]
async fn an_xcp_ng_connections_saved_secrets_stay_where_they_were_entered_for() -> TestResult {
    let (api, hints) = or_skip!(Api::start_infra().await?);
    let probe = api.own_probe().await?;
    let other_probe = api.own_probe().await?;
    let created = ok(api
        .create(
            CONNECTIONS,
            json!({ "name": "Lab XO", "connectionType": "XenOrchestra", "address": "xo.example.com", "openMetricsSecret": " secret ", "apiToken": "token", "collectionProbeId": probe }),
        )
        .await?);
    let id = id_of(&created);
    assert!(hints.told(probe, "xcpNg").await?);
    // What its probe learned of the pool at the old address, and of the old token.
    let learned = r#"UPDATE "XcpNgConnection" SET "collectionStatus" = 'Failed', "collectionError" = 'Refused.',
             "xapiMasterAddress" = '10.0.0.10', "apiTokenExpiresAt" = now() WHERE "_id" = $1"#;
    let learn = || sqlx::query(learned).bind(Uuid::parse_str(&id).unwrap_or_default());
    learn().execute(&api.pool).await?;

    api.refuses_updates(CONNECTIONS, &id, &[
        (
            json!({ "address": "xo2.example.com" }),
            "Enter the OpenMetrics secret again: a saved secret is only sent to the address it was entered for.",
        ),
        (
            json!({ "collectionProbeId": other_probe, "openMetricsSecret": "" }),
            "Enter the OpenMetrics secret again: a saved secret is only sent through the probe it was entered for.",
        ),
        (
            json!({ "trustedCertificateFingerprint": "AB".repeat(32) }),
            "Enter the OpenMetrics secret again: a saved secret is only sent to the certificate that was trusted when it was entered.",
        ),
        (
            json!({ "username": "root" }),
            "A Xen Orchestra connection takes no XAPI account: leave the user name and password out.",
        ),
    ])
    .await?;
    let row = api.saved("XcpNgConnection", &id).await?;
    assert_eq!(row["openMetricsSecret"], json!("secret"));
    assert_eq!(row["apiToken"], json!("token"));
    assert_eq!(row["collectionSettingsVersion"], json!(1));
    assert!(!hints.told(probe, "xcpNg").await?);

    // A renewed token: its expiry is read again, at the same pool.
    ok(api
        .update(CONNECTIONS, &id, json!({ "apiToken": "renewed" }))
        .await?);
    let row = api.saved("XcpNgConnection", &id).await?;
    assert_eq!(row["apiToken"], json!("renewed"));
    assert_eq!(row["apiTokenExpiresAt"], Value::Null);
    assert_eq!(row["xapiMasterAddress"], json!("10.0.0.10"));
    assert_eq!(row["collectionStatus"], json!("Pending"));
    assert_eq!(row["collectionError"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(2));
    assert!(hints.told(probe, "xcpNg").await?);

    // Moved with its secret entered again: the token, which was not, is forgotten.
    learn().execute(&api.pool).await?;
    ok(api
        .update(
            CONNECTIONS,
            &id,
            json!({ "address": "xo2.example.com", "collectionProbeId": other_probe, "openMetricsSecret": "new-secret" }),
        )
        .await?);
    let row = api.saved("XcpNgConnection", &id).await?;
    assert_eq!(row["address"], json!("https://xo2.example.com"));
    assert_eq!(row["openMetricsSecret"], json!("new-secret"));
    assert_eq!(row["apiToken"], Value::Null);
    assert_eq!(row["isApiTokenSet"], json!(false));
    assert_eq!(row["xapiMasterAddress"], Value::Null);
    assert_eq!(row["collectionSettingsVersion"], json!(3));
    assert!(hints.told(other_probe, "xcpNg").await?);
    Ok(())
}
