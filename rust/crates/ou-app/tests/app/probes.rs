//! The probes' API on Node's tables, and the ClickHouse inserts its network
//! flows and syslog lines go through.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use chrono::Utc;
use ou_app::database::AppDatabase;
use ou_app::datastores::{clickhouse_client, Datastores};
use ou_app::probes::{self, ClickHouseInserts};
use ou_app::telemetry_import::ServerTelemetryImporter;
use ou_app::workers;
use ou_config::{DatastoreConfig, EnvSource};
use ou_db_ch::schema::{apply_clickhouse_baseline, ClickHouseBaseline, ClusterTarget};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig, IngestBuffer, WalRecord};
use ou_db_pg::{find_table, InteractionProps};
use ou_ingest::probe_ingest::WRONG_PROBE_ID_OR_KEY_MESSAGE;
use ou_monitor::probe_store::PgProbeStore;
use ou_testkit::TestClickHouseDatabase;
use ou_workers::consumers::probe_ingest_queues::{ProbeIngestQueueConsumer, ProbeIngestQueueKind};
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use uuid::Uuid;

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
    let of_a_history = tokio::time::timeout(LIMIT, inserts.append_history(&batch)).await?;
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
    of_a_history?;
    assert_eq!(counted?.trim(), "4");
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

/// The key the probes of the servers below register with.
const REGISTER_PROBE_KEY: &str = concat!("probe-registration-", "b2c3d4e5f6a7b8c9d0e1");

/// A server: its records, its probes' routes, and the probes as those routes read them.
struct Server {
    datastores: Datastores,
    database: AppDatabase,
    routes: Router,
    probes: PgProbeStore,
}

impl Server {
    async fn start(env: &EnvSource) -> TestResult<Self> {
        let datastores = Datastores::connect(env, Duration::from_secs(5)).await?;
        let database = AppDatabase::new(env, &datastores)?;
        let routes = probes::router(env, &datastores, &database, "probe-test-key", None);
        let config = database.config();
        let probes = PgProbeStore::new(
            datastores.postgres.clone(),
            database.service(),
            config.encryption_secret,
            config.previous_encryption_secret,
        )
        .with_cache(datastores.server_cache());
        Ok(Self {
            datastores,
            database,
            routes,
            probes,
        })
    }
}

/// What each of `servers` makes of `probe` when it comes with `key`: the answer to its
/// heartbeat, and the project whose probe it is.
async fn let_in(
    servers: &[Server],
    probe: Uuid,
    key: &str,
) -> TestResult<Vec<(u16, Option<String>)>> {
    let heartbeat = json!({ "probeId": probe.to_string(), "probeKey": key });
    let mut taken = Vec::new();
    for server in servers {
        let answer = post_json(&server.routes, "/probe-ingest/alive", &heartbeat, &[]).await?;
        let found = server
            .probes
            .find_probe_by_key(&probe.to_string(), key)
            .await?;
        let project = found.and_then(|probe| probe.project_id);
        taken.push((answer.status.as_u16(), project));
    }
    Ok(taken)
}

/// A new probe of the whole installation, which each of `servers` has let in: its id and key.
async fn a_probe(servers: &[Server]) -> TestResult<(Uuid, String)> {
    let key = Uuid::new_v4().to_string();
    let registration = json!({
        "registerProbeKey": REGISTER_PROBE_KEY,
        "probeKey": key,
        "probeName": format!("Probe {key}"),
    });
    let routes = &servers.first().ok_or("no server")?.routes;
    let registered = post_json(routes, "/probe-ingest/register", &registration, &[]).await?;
    assert_eq!(registered.status, 200, "{}", registered.body);
    let id = Uuid::parse_str(registered.json()?["_id"].as_str().unwrap_or_default())?;
    // The second time a server knows it already.
    for _ in 0..2 {
        assert_eq!(
            let_in(servers, id, &key).await?,
            vec![(200, None); servers.len()]
        );
    }
    Ok((id, key))
}

/// A key that was reset, and a probe that was deleted, are refused by every server from then on,
/// and a probe that was given to a project is that project's, with Valkey and without (#17797).
#[tokio::test]
async fn what_a_probe_was_let_in_with_counts_no_more_once_it_changed() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let table = find_table("Probe").ok_or("no probes")?;
    let root = InteractionProps::root();
    let settings = [
        ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY),
        ("VALKEY_HOST", ""),
    ];
    // Without a Valkey there is one server.
    for (settings, count) in [(&settings[..1], 2), (&settings[..], 1)] {
        let env = services.env(settings);
        let mut servers = Vec::new();
        for _ in 0..count {
            servers.push(Server::start(&env).await?);
        }
        let changes = servers.last().ok_or("no server")?;
        let service = changes.database.service();
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
        )
        .bind(project)
        .bind(format!("shop-{project}"))
        .execute(&changes.datastores.postgres)
        .await?;
        let row = |data: Value| data.as_object().cloned().unwrap_or_default();
        let refused = vec![(400, None); count];

        let (reset, first) = a_probe(&servers).await?;
        let second = Uuid::new_v4().to_string();
        let data = row(json!({ "key": second }));
        service
            .update_one_by_id(table, reset, data, None, &root)
            .await?;
        assert_eq!(let_in(&servers, reset, &first).await?, refused, "the old");
        let taken = let_in(&servers, reset, &second).await?;
        assert_eq!(taken, vec![(200, None); count], "the new");
        let again = let_in(&servers, reset, &first).await?;
        assert_eq!(again, refused, "the old, after the new was let in");

        let (moved, key) = a_probe(&servers).await?;
        let data = row(json!({ "projectId": project.to_string(), "isGlobalProbe": false }));
        service
            .update_one_by_id(table, moved, data, None, &root)
            .await?;
        let taken = let_in(&servers, moved, &key).await?;
        assert_eq!(taken, vec![(200, Some(project.to_string())); count]);

        let (deleted, key) = a_probe(&servers).await?;
        service
            .delete_one_by_id(table, deleted, false, &root)
            .await?;
        assert_eq!(let_in(&servers, deleted, &key).await?, refused, "deleted");
    }
    Ok(())
}

/// A check that a probe is too old for says which release to update it to: the one that this
/// server runs (#18152).
#[tokio::test]
async fn a_check_that_a_probe_is_too_old_for_names_the_servers_release() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let env = services.env(&[
        ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY),
        ("APP_VERSION", "18.8.1"),
    ]);
    let servers = [Server::start(&env).await?];
    let (probe, key) = a_probe(&servers).await?;
    let pool = &servers[0].datastores.postgres;
    workers::ensure_queue(pool).await?;
    let (project, test) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{project}"))
    .execute(pool)
    .await?;
    let steps = json!({ "_type": "MonitorSteps", "value": { "monitorStepsInstanceArray": [
        { "_type": "MonitorStep", "value": { "id": "step-1", "requestBody": "[1, 2, 3]" } }
    ] } });
    sqlx::query(
        r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId",
             "monitorSteps", "isInQueue") VALUES ($1, 1, $2, 'API', $3, $4, true)"#,
    )
    .bind(test)
    .bind(project)
    .bind(probe)
    .bind(steps)
    .execute(pool)
    .await?;

    // The request of a probe that says nothing of what it can do.
    let request = json!({ "probeId": probe.to_string(), "probeKey": key });
    let answer = post_json(&servers[0].routes, "/monitor-test/list", &request, &[]).await?;
    assert_eq!(answer.status, 200, "{}", answer.body);
    let queued: Vec<Value> = sqlx::query_scalar(r#"SELECT "payload" FROM "ou_jobs""#)
        .fetch_all(pool)
        .await?;
    let of_test = |job: &&Value| job["testId"] == test.to_string();
    let report = queued.iter().find(of_test).ok_or("no report of the step")?;
    assert_eq!(
        report["probeMonitorResponse"]["failureCause"],
        "This probe is too old to send a request body that is a JSON array, a single value or \
         text, so the check did not run. Update the probe to OneUptime 18.8.1, the release this \
         OneUptime runs."
    );
    Ok(())
}

/// A saved login goes to one of the instance's probes only on a server that does not bill its
/// projects, as `BILLING_ENABLED` says (#18924).
#[tokio::test]
async fn a_server_that_bills_its_projects_hands_its_own_probes_no_saved_login() -> TestResult {
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let registration = ("REGISTER_PROBE_KEY", REGISTER_PROBE_KEY);
    let billing = services.env(&[registration, ("BILLING_ENABLED", "true")]);
    let servers = [
        Server::start(&billing).await?,
        Server::start(&services.env(&[registration])).await?,
    ];
    let (probe, key) = a_probe(&servers).await?;
    let pool = &servers[0].datastores.postgres;
    let (project, vcenter) = (Uuid::new_v4(), Uuid::new_v4());
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Shop', $2)"#,
    )
    .bind(project)
    .bind(format!("shop-{project}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "VMwareVCenter" ("_id", "version", "projectId", "name", "slug",
             "vcenterUrl", "collectionMethod", "collectionProbeId")
           VALUES ($1, 1, $2, 'Berlin', 'berlin', 'https://vc.example.com', 'Probe', $3)"#,
    )
    .bind(vcenter)
    .bind(project)
    .bind(probe)
    .execute(pool)
    .await?;
    let request = json!({ "probeId": probe.to_string(), "probeKey": key });
    let mut handed_out = Vec::new();
    for server in &servers {
        let answer = post_json(
            &server.routes,
            "/probe-ingest/probe/vmware/work",
            &request,
            &[],
        )
        .await?;
        assert_eq!(answer.status, 200, "{}", answer.body);
        handed_out.push(answer.json()?["collections"].as_array().map_or(0, Vec::len));
    }
    assert_eq!(handed_out, [0, 1]);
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
            // The requests wait for as long as the table is held, however long that takes here.
            ("DATABASE_LOCK_TIMEOUT_MS", "0"),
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

#[tokio::test]
async fn xcp_ng_probe_work_and_collection_round_trip_through_postgres_and_clickhouse() -> TestResult
{
    let Some(services) = Services::start().await? else {
        return Ok(());
    };
    let Some(ch_db) = TestClickHouseDatabase::reserve()? else {
        return Ok(());
    };
    let mut ch_cfg = ClickHouseConfig::new(ch_db.server().base_url.clone());
    ch_cfg.database = ch_db.database().to_string();
    ch_cfg.username = ch_db.server().username.clone();
    ch_cfg.password = ch_db.server().password.clone();
    let ch_client = ClickHouseClient::new(ch_cfg)?;
    let target = ClusterTarget::new(ch_db.database(), "oneuptime", None)?;
    apply_clickhouse_baseline(&ch_client, ClickHouseBaseline::embedded()?, &target).await?;

    let encryption_secret = concat!("xcp-ng-roundtrip-", "encryption-0123456789");
    let env = services.env(&[("ENCRYPTION_SECRET", encryption_secret)]);
    let datastores = Datastores::connect(&env, Duration::from_secs(5)).await?;
    let database = AppDatabase::new(&env, &datastores)?;
    let routes = probes::router(&env, &datastores, &database, encryption_secret, None);

    let project_id = Uuid::new_v4();
    let probe_id = Uuid::new_v4();
    let probe_key = concat!("xcp-roundtrip-", "probe-key-0123456789");
    let conn_id = Uuid::new_v4();
    let pool_uuid = "88888888-8888-4888-8888-888888888888";

    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug")
           VALUES ($1, 1, 'XCP Roundtrip', $2)"#,
    )
    .bind(project_id)
    .bind(format!("xcp-rt-{}", project_id.simple()))
    .execute(&datastores.postgres)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe"
             ("_id", "version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $3, 'Roundtrip Probe', $4, '1.0.0', false)"#,
    )
    .bind(probe_id)
    .bind(project_id)
    .bind(probe_key)
    .bind(format!("rt-probe-{}", probe_id.simple()))
    .execute(&datastores.postgres)
    .await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgConnection"
             ("_id", "version", "projectId", "name", "collectionProbeId",
              "address", "connectionType", "openMetricsSecret", "apiToken", "isApiTokenSet",
              "collectionSettingsVersion", "collectionIntervalInMinutes")
           VALUES ($1, 1, $2, 'XO Live', $3, 'https://xo.live.internal', 'XenOrchestra',
                   $4, $5, true, 1, 5)"#,
    )
    .bind(conn_id)
    .bind(project_id)
    .bind(probe_id)
    .bind(ou_crypto::encrypt("om-secret", encryption_secret))
    .bind(ou_crypto::encrypt("xo-api-token", encryption_secret))
    .execute(&datastores.postgres)
    .await?;

    let pool_db_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "XcpNgPool"
             ("_id", "version", "projectId", "name", "slug", "poolIdentifier",
              "collectionMethod", "xcpNgConnectionId")
           VALUES ($1, 1, $2, 'Live Pool', $3, $4, 'Probe', $5)"#,
    )
    .bind(pool_db_id)
    .bind(project_id)
    .bind(format!("live-pool-{}", pool_db_id.simple()))
    .bind(pool_uuid)
    .bind(conn_id)
    .execute(&datastores.postgres)
    .await?;
    sqlx::query(
        r#"INSERT INTO "XcpNgResource"
             ("_id", "version", "projectId", "xcpNgPoolId", "kind", "externalId", "name", "lastSeenAt")
           VALUES ($1, 1, $2, $3, 'Host', 'host-live-1', 'node-live-1', now()),
                  ($4, 1, $2, $3, 'VM', 'vm-live-1', 'web-1', now())"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(pool_db_id)
    .bind(Uuid::new_v4())
    .execute(&datastores.postgres)
    .await?;

    // 1. First `/probe-ingest/probe/xcp-ng/work` hands out the connection with `events` (`checkPatches: true`).
    let first_work = post_json(
        &routes,
        "/probe-ingest/probe/xcp-ng/work",
        &json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
        &[],
    )
    .await?;
    assert_eq!(first_work.status, 200, "{}", first_work.body);
    let first_json = first_work.json()?;
    assert_eq!(
        first_json["collections"][0]["xcpNgConnectionId"],
        conn_id.to_string()
    );
    assert_eq!(
        first_json["collections"][0]["events"]["checkPatches"],
        json!(true)
    );
    assert_eq!(
        first_json["collections"][0]["events"]["pools"][0]["poolId"],
        json!(pool_uuid)
    );

    // 2. Process the probe's collection report through `ProbeIngestQueueConsumer(XcpNgCollection)`
    //    using the production `ServerTelemetryImporter` wired to live ClickHouse!
    let importer = Arc::new(ServerTelemetryImporter::new(
        None,
        ClickHouseInserts::new(ch_client.clone()),
        Arc::new(database.project_admission(datastores.postgres.clone())),
    ));
    let deps = ExecutorDeps::new(
        datastores.postgres.clone(),
        database.service().clone(),
        datastores.cache_backend(),
    )
    .with_env(env.clone())
    .with_telemetry_importer(importer);
    let consumer = ProbeIngestQueueConsumer::new(deps, ProbeIngestQueueKind::XcpNgCollection);

    let now_iso = Utc::now().to_rfc3339();
    let now_nanos = Utc::now()
        .timestamp_nanos_opt()
        .unwrap_or(1_776_420_000_000_000_000)
        .to_string();
    let report = json!({
        "probeId": probe_id.to_string(),
        "kind": "xcp-ng",
        "collection": {
            "xcpNgConnectionId": conn_id.to_string(),
            "status": "Succeeded",
            "settingsVersion": 1,
            "collectedAt": now_iso,
            "summary": { "connectionType": "XenOrchestra", "warnings": [] },
            "resourceMetrics": [
                {
                    "resource": {
                        "attributes": [
                            { "key": "xcp_ng.pool.id", "value": { "stringValue": pool_uuid } },
                            { "key": "xcp_ng.pool.name", "value": { "stringValue": "Live Pool" } }
                        ]
                    },
                    "scopeMetrics": [{
                        "scope": { "name": "oneuptime-probe-xcp-ng" },
                        "metrics": [{
                            "name": "xcp_ng.host.cpu.utilization",
                            "gauge": {
                                "dataPoints": [{
                                    "timeUnixNano": now_nanos,
                                    "asDouble": 0.42
                                }]
                            }
                        }]
                    }]
                }
            ],
            "events": {
                "pools": [{
                    "poolId": pool_uuid,
                    "poolState": {
                        "poolId": pool_uuid,
                        "haEnabled": true,
                        "haHostFailuresToTolerate": 1,
                        "haPlanExistsFor": 1,
                        "masterHostUuid": "host-live-1"
                    },
                    "messages": [{
                        "uuid": "msg-live-crash",
                        "poolId": pool_uuid,
                        "name": "VM_CRASHED",
                        "priority": 2,
                        "objectClass": "VM",
                        "objectUuid": "vm-live-1",
                        "timestamp": now_iso,
                        "body": "Kernel panic"
                    }],
                    "messageWatermark": {
                        "readUntil": now_iso,
                        "uuidsAtReadUntil": ["msg-live-crash"]
                    },
                    "clearedMessageIds": []
                }],
                "backupRuns": [{
                    "runId": "run-live-1",
                    "jobId": "job-live",
                    "jobName": "Live Nightly",
                    "status": "failure",
                    "startedAt": now_iso,
                    "endedAt": now_iso,
                    "error": "Disk full",
                    "vms": [{ "vmId": "vm-live-1", "vmName": "web-1", "status": "failure", "error": "Disk full" }],
                    "includedVmIds": ["vm-live-1"],
                    "includedPoolIds": [pool_uuid]
                }],
                "backupWatermark": {
                    "readSince": 1_776_420_000_000_i64,
                    "deliveredRunIds": ["run-live-1"],
                    "trackedRuns": []
                },
                "hostPatches": [{
                    "hostId": "host-live-1",
                    "patchCount": 3,
                    "patches": [{ "name": "xen-4.17" }]
                }],
                "problems": {},
                "warnings": []
            }
        }
    });
    consumer
        .process_payload(&report)
        .await
        .map_err(|err| err.to_string())?;

    // 3. Real ClickHouse verification: BOTH LogItemV3 and MetricItemV3 rows landed cleanly!
    let log_rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT severityText, body FROM LogItemV3 WHERE projectId = '{project_id}' ORDER BY body"
        ))
        .await?;
    assert_eq!(
        log_rows.len(),
        2,
        "expected VM_CRASHED + backup failure logs in live ClickHouse: {log_rows:?}"
    );
    let metric_rows: Vec<Value> = ch_client
        .query_json_rows(&format!(
            "SELECT name, value FROM MetricItemV3 WHERE projectId = '{project_id}'"
        ))
        .await?;
    let metric_names: Vec<&str> = metric_rows
        .iter()
        .filter_map(|r| r.get("name").and_then(Value::as_str))
        .collect();
    assert!(
        metric_names.contains(&"xcp_ng.host.cpu.utilization"),
        "expected probe metric in ClickHouse: {metric_names:?}"
    );
    assert!(
        metric_names.contains(&"xcp_ng.pool.ha.enabled"),
        "expected derived HA metric in ClickHouse: {metric_names:?}"
    );
    assert!(
        metric_names.contains(&"xcp_ng.host.missing_patches"),
        "expected derived missing-patches metric in ClickHouse: {metric_names:?}"
    );

    // 4. Make the connection due again and poll `/probe-ingest/xcp-ng/work`:
    //    the server now hands back the committed pool watermark, openMessageIds, backupWatermark,
    //    and `checkPatches: false`!
    sqlx::query(
        r#"UPDATE "XcpNgConnection"
           SET "nextCollectionAt" = now() - interval '5 minutes'
           WHERE "_id" = $1"#,
    )
    .bind(conn_id)
    .execute(&datastores.postgres)
    .await?;

    let second_work = post_json(
        &routes,
        "/probe-ingest/probe/xcp-ng/work",
        &json!({ "probeId": probe_id.to_string(), "probeKey": probe_key }),
        &[],
    )
    .await?;
    assert_eq!(second_work.status, 200, "{}", second_work.body);
    let second_events = &second_work.json()?["collections"][0]["events"];
    assert_eq!(second_events["checkPatches"], json!(false));
    assert_eq!(
        second_events["backupWatermark"]["deliveredRunIds"],
        json!(["run-live-1"])
    );
    assert_eq!(second_events["pools"][0]["poolId"], json!(pool_uuid));
    assert_eq!(
        second_events["pools"][0]["openMessageIds"],
        json!(["msg-live-crash"])
    );

    Ok(())
}
