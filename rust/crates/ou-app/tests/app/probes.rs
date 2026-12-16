//! The probes' API on Node's tables, and the ClickHouse inserts its network
//! flows and syslog lines go through.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ou_app::database::AppDatabase;
use ou_app::datastores::{clickhouse_client, Datastores};
use ou_app::probes::{self, ClickHouseInserts};
use ou_config::{DatastoreConfig, EnvSource};
use ou_db_ch::{IngestBuffer, WalRecord};
use ou_ingest::probe_ingest::WRONG_PROBE_ID_OR_KEY_MESSAGE;
use serde_json::json;

use crate::support::{clickhouse_pairs, post_json, Services, TestResult, LIMIT};

#[tokio::test]
async fn each_batch_is_inserted_into_clickhouse_as_it_comes() -> TestResult {
    let Some(url) = ou_testkit::service_url("OU_TEST_CLICKHOUSE_URL")? else {
        return Ok(());
    };
    let env = EnvSource::from_pairs(clickhouse_pairs(&url)?);
    let client = clickhouse_client(&DatastoreConfig::from_env(&env).clickhouse)?;
    let since_epoch = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let table = format!("ou_app_inserts_{}_{since_epoch}", std::process::id());
    let create = format!("CREATE TABLE {table} (n UInt32, s String) ENGINE = Memory");
    tokio::time::timeout(LIMIT, client.execute(&create)).await??;

    let inserts = ClickHouseInserts::new(client.clone());
    let batch = WalRecord {
        table: table.clone(),
        payload: b"{\"n\":1,\"s\":\"a\"}\n{\"n\":2,\"s\":\"b\"}\n".to_vec(),
    };
    let inserted = tokio::time::timeout(LIMIT, inserts.append(&batch)).await?;
    let count = format!("SELECT count() FROM {table}");
    let counted = tokio::time::timeout(LIMIT, client.execute(&count)).await?;
    // A table ClickHouse does not have refuses the batch, for the route to answer 503.
    let missing = WalRecord {
        table: format!("{table}_missing"),
        payload: batch.payload.clone(),
    };
    let refused = tokio::time::timeout(LIMIT, inserts.append(&missing)).await?;
    let pending = inserts.read_pending().await?;
    let drop = format!("DROP TABLE {table}");
    tokio::time::timeout(LIMIT, client.execute(&drop)).await??;

    inserted?;
    assert_eq!(counted?.trim(), "2");
    assert!(refused.is_err());
    // Nothing is held between requests.
    assert!(pending.is_empty());
    assert_eq!(inserts.buffered_bytes(), 0);
    Ok(())
}

#[tokio::test]
async fn probes_register_and_stay_alive_in_nodes_tables() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let register_key = concat!("probe-registration-", "a1b2c3d4e5f6a7b8c9d0");
    let webhook_secret = concat!("inbound-webhook-", "f0e1d2c3b4a5f6e7d8c9");
    let env = services.env(&[
        ("REGISTER_PROBE_KEY", register_key),
        ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
        ("INBOUND_EMAIL_WEBHOOK_SECRET", webhook_secret),
    ]);
    let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let routes = probes::router(&env, &datastores, &database);

    let probe_key = concat!("probe-own-", "0f1e2d3c4b5a69788796");
    let registration = json!({
        "registerProbeKey": register_key,
        "probeKey": probe_key,
        "probeName": "Rust global probe",
    });
    let registered = post_json(&routes, "/probe-ingest/register", &registration, &[]).await?;
    assert_eq!(registered.status, 200, "{}", registered.body);
    let id = registered.json()?["_id"]
        .as_str()
        .unwrap_or_default()
        .to_string();
    let stored = sqlx::query_scalar::<_, String>(
        r#"SELECT "name" FROM "Probe" WHERE "_id"::text = $1 AND "isGlobalProbe""#,
    )
    .bind(&id)
    .fetch_optional(&datastores.postgres);
    let stored = tokio::time::timeout(LIMIT, stored).await??;
    assert_eq!(stored.as_deref(), Some("Rust global probe"));

    // Its heartbeat is taken with its key, at each of Node's prefixes.
    let heartbeat = json!({ "probeId": id, "probeKey": probe_key });
    for prefix in ["/probe-ingest", "/ingestor", ""] {
        let alive = post_json(&routes, &format!("{prefix}/alive"), &heartbeat, &[]).await?;
        assert_eq!(
            (alive.status.as_u16(), alive.body.as_str()),
            (200, "{}"),
            "{prefix}"
        );
    }
    let wrong = json!({ "probeId": id, "probeKey": concat!("not-", "its-own-key-0123456789") });
    let refused = post_json(&routes, "/probe-ingest/alive", &wrong, &[]).await?;
    assert!(refused.status.is_client_error(), "{}", refused.status);
    assert_eq!(refused.json()?["message"], WRONG_PROBE_ID_OR_KEY_MESSAGE);

    // The inbound email webhook takes the domain and the secret it is set to.
    let email = json!({ "from": "a@example.com", "to": "b@inbound.example.com" });
    let forged = post_json(&routes, "/incoming-email/sendgrid/forged", &email, &[]).await?;
    assert_eq!(forged.status, 403, "{}", forged.body);
    let unset = services.env(&[]);
    let unconfigured = probes::router(&unset, &datastores, &database);
    let path = format!("/incoming-email/sendgrid/{webhook_secret}");
    let refused = post_json(&unconfigured, &path, &email, &[]).await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    // A secret the guide prints proves nothing: every delivery is refused,
    // with 503, which the provider retries (`getUsableInboundEmailWebhookSecret`).
    let placeholder = services.env(&[
        ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
        ("INBOUND_EMAIL_WEBHOOK_SECRET", "Your-Secret"),
    ]);
    let from_the_guide = probes::router(&placeholder, &datastores, &database);
    let refused = post_json(
        &from_the_guide,
        "/incoming-email/sendgrid/Your-Secret",
        &email,
        &[],
    )
    .await?;
    assert_eq!(refused.status, 503, "{}", refused.body);
    Ok(())
}
