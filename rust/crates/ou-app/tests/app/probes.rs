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

/// How many sessions of `pool`'s database wait for a lock, once the same number has waited
/// for half a second.
async fn sessions_waiting_for_a_lock(pool: &sqlx::PgPool) -> TestResult<i64> {
    let count = || {
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM pg_stat_activity \
             WHERE datname = current_database() AND wait_event_type = 'Lock'",
        )
        .fetch_one(pool)
    };
    let settled = async {
        let (mut waiting, mut seen) = (count().await?, 0);
        while waiting == 0 || seen < 10 {
            tokio::time::sleep(Duration::from_millis(50)).await;
            let now = count().await?;
            seen = if now == waiting { seen + 1 } else { 0 };
            waiting = now;
        }
        Ok::<i64, sqlx::Error>(waiting)
    };
    Ok(tokio::time::timeout(LIMIT, settled).await??)
}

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
    let routes = probes::router(&env, &datastores, &database, "probe-test-signing-key", None);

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
    let unconfigured = probes::router(
        &unset,
        &datastores,
        &database,
        "probe-test-signing-key",
        None,
    );
    let path = format!("/incoming-email/sendgrid/{webhook_secret}");
    let refused = post_json(&unconfigured, &path, &email, &[]).await?;
    assert_eq!(refused.status, 400, "{}", refused.body);
    // A secret the guide prints proves nothing: every delivery is refused,
    // with 503, which the provider retries (`getUsableInboundEmailWebhookSecret`).
    let placeholder = services.env(&[
        ("INBOUND_EMAIL_DOMAIN", "inbound.example.com"),
        ("INBOUND_EMAIL_WEBHOOK_SECRET", "Your-Secret"),
    ]);
    let from_the_guide = probes::router(
        &placeholder,
        &datastores,
        &database,
        "probe-test-signing-key",
        None,
    );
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

#[tokio::test]
async fn the_probes_requests_for_work_hold_their_share_of_the_pool() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let register_key = concat!("probe-registration-", "b7c8d9e0f1a2b3c4d5e6");
    let probe_key = concat!("probe-own-", "9a8b7c6d5e4f3a2b1c0d");
    // A fifth of the pool each lane, or what the setting says (#14723).
    for (requests, held) in [(None, 3), (Some("1"), 1)] {
        let mut settings = vec![
            ("REGISTER_PROBE_KEY", register_key),
            ("DATABASE_MAX_OPEN_CONNECTIONS", "15"),
        ];
        settings.extend(requests.map(|set| ("PROBE_SCHEDULING_MAX_CONCURRENT_REQUESTS", set)));
        let env = services.env(&settings);
        let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
        let database = AppDatabase::new(&env, &datastores)?;
        let routes = probes::router(&env, &datastores, &database, "probe-test-signing-key", None);
        let registration = json!({
            "registerProbeKey": register_key,
            "probeKey": probe_key,
            "probeName": "Asks for work",
        });
        let registered = post_json(&routes, "/probe-ingest/register", &registration, &[]).await?;
        let id = registered.json()?["_id"].clone();
        let ask = json!({ "probeId": id, "probeKey": probe_key, "limit": 10 });
        let pending_count = || post_json(&routes, "/probe-ingest/monitor/pending-count", &ask, &[]);
        assert_eq!(pending_count().await?.json()?, json!({ "count": 0 }));
        // As another server counted a moment ago.
        let last = format!(
            "probe-pending-count-{}",
            id.as_str().ok_or("the probe has no id")?
        );
        let cache = datastores.cache_backend();
        cache.set(&last, "7".to_string(), LIMIT).await?;

        // Nothing is handed out while this holds the monitors' table, so each request
        // that has a slot keeps it, and its connection.
        let mut holding = datastores.postgres.begin().await?;
        sqlx::query(r#"LOCK TABLE "MonitorProbe" IN ACCESS EXCLUSIVE MODE"#)
            .execute(&mut *holding)
            .await?;
        let asked = futures::future::join_all(
            (0..8).map(|_| post_json(&routes, "/probe-ingest/monitor/list", &ask, &[])),
        );
        let watched = async {
            let waiting = sessions_waiting_for_a_lock(&datastores.postgres).await?;
            // The probe's autoscaler is told its last count, not made to wait or told 0
            // (#14741).
            let count = pending_count().await?.json()?;
            holding.rollback().await?;
            TestResult::Ok((waiting, count))
        };
        let (answers, watched) = tokio::join!(asked, watched);
        assert_eq!(watched?, (held, json!({ "count": 7 })), "{requests:?}");
        // The rest waited for a slot, and each is answered once one is free.
        for answer in answers {
            let answer = answer?;
            assert_eq!(answer.status, 200, "{}", answer.body);
        }
    }
    Ok(())
}
