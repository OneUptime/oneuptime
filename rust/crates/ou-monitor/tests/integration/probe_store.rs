//! The probe API's store against PostgreSQL, on rows written as Node writes
//! them: keys, registration and heartbeats in `Probe`; the monitor claim
//! (which rows are due, the locks, the next-ping times, the fetch limit);
//! pending counts; monitor test claims.

use chrono::{DateTime, Datelike, Duration, Timelike, Utc, Weekday};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_model_hooks::monitoring_interval::next_probe_check_after;
use ou_monitor::claimed_monitor::PROBE_MONITOR_STEPS_VERSION;
use ou_monitor::probe_store::{
    canonical_address, canonical_version, claim_limit, handed_out_everything_due,
    monitors_due_header, read_synthetic_limit, reported_version_of, synthetic_claim_limit,
    GlobalProbeRegistration, MonitorClaim, PgProbeStore, ProbeHeartbeat,
};
use ou_testkit::TestPgDatabase;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use std::error::Error;
use std::sync::Arc;
use uuid::Uuid;

mod beside_others;
mod started_again;

type TestResult = Result<(), Box<dyn Error>>;

/// The encryption secret the rows are written with (built, not a credential).
fn secret() -> String {
    concat!("probe-store-", "test-", "encryption").to_string()
}

/// A key the repository ships (refused everywhere), built at run time.
fn shipped_key() -> String {
    format!("{}-{}", "please", "change-this")
}

const NODE_ANSWERS: &str = include_str!("../fixtures/node_claimed_monitors.json");

fn node_case(name: &str) -> Result<Value, Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_ANSWERS)?;
    cases
        .into_iter()
        .find(|case| case["name"] == name)
        .ok_or_else(|| format!("no Node answer named {name}").into())
}

struct Fixture {
    _db: TestPgDatabase,
    pool: PgPool,
    store: PgProbeStore,
}

async fn fixture() -> Result<Option<Fixture>, Box<dyn Error>> {
    let Some((db, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: secret(),
            ..PgServiceConfig::default()
        },
    );
    let store = PgProbeStore::new(pool.clone(), Arc::new(service), secret(), None);
    Ok(Some(Fixture {
        _db: db,
        pool,
        store,
    }))
}

async fn project(pool: &PgPool, id: Uuid) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, $2, $3)"#,
    )
    .bind(id)
    .bind(format!("Project {id}"))
    .bind(format!("project-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

async fn monitor_status(pool: &PgPool, project_id: Uuid) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(format!("operational-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

struct MonitorSeed<'a> {
    id: Uuid,
    project_id: Uuid,
    status_id: Uuid,
    monitor_type: &'a str,
    interval: Option<&'a str>,
    steps: Value,
}

async fn monitor(pool: &PgPool, seed: MonitorSeed<'_>) -> Result<Uuid, sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, $3, $4, $5, $6, $7, $8)"#,
    )
    .bind(seed.id)
    .bind(seed.project_id)
    .bind(format!("Monitor {}", seed.id))
    .bind(format!("monitor-{}", seed.id))
    .bind(seed.monitor_type)
    .bind(seed.status_id)
    .bind(seed.steps)
    .bind(seed.interval)
    .execute(pool)
    .await?;
    Ok(seed.id)
}

async fn probe(pool: &PgPool, key: &str, name: &str, is_global: bool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, $3, $4, '1.0.0', $5)"#,
    )
    .bind(id)
    .bind(key)
    .bind(name)
    .bind(format!("probe-{id}"))
    .bind(is_global)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn monitor_probe(
    pool: &PgPool,
    project_id: Uuid,
    probe_id: Uuid,
    monitor_id: Uuid,
    next_ping_at: Option<DateTime<Utc>>,
) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("_id", "version", "projectId", "probeId", "monitorId", "nextPingAt")
           VALUES ($1, 1, $2, $3, $4, $5)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_id)
    .bind(next_ping_at)
    .execute(pool)
    .await?;
    Ok(id)
}

async fn pings_of(
    pool: &PgPool,
    id: Uuid,
) -> Result<(Option<DateTime<Utc>>, Option<DateTime<Utc>>), sqlx::Error> {
    let row =
        sqlx::query(r#"SELECT "lastPingAt", "nextPingAt" FROM "MonitorProbe" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(pool)
            .await?;
    Ok((row.try_get("lastPingAt")?, row.try_get("nextPingAt")?))
}

/// How long a test that claims more than once may take from its start to its last claim.
const CLAIMS_WITHIN: Duration = Duration::seconds(15);

/// Waits, when the minute turns within [`CLAIMS_WITHIN`], until it has turned (#15605). A claim
/// gives a row on `* * * * *` the start of the next minute as its next ping, so a later claim
/// that expects that row not to be due yet must be made before the minute turns: one made after
/// it hands the row out again.
async fn clear_of_the_minute_turn() {
    let into_the_minute = Utc::now().timestamp_millis().rem_euclid(60_000);
    let left = 60_000 - into_the_minute;
    if left < CLAIMS_WITHIN.num_milliseconds() {
        let wait = u64::try_from(left).unwrap_or_default() + 100;
        tokio::time::sleep(std::time::Duration::from_millis(wait)).await;
    }
}

fn port_steps() -> Result<Value, Box<dyn Error>> {
    Ok(node_case("port-default")?["row"]["monitorSteps"].clone())
}

#[test]
fn reads_what_a_probe_asks_for_as_node_does() {
    assert_eq!(claim_limit(None), 100);
    assert_eq!(claim_limit(Some(&json!(null))), 100);
    assert_eq!(claim_limit(Some(&json!(0))), 100);
    assert_eq!(claim_limit(Some(&json!(false))), 100);
    assert_eq!(claim_limit(Some(&json!(""))), 100);
    assert_eq!(claim_limit(Some(&json!(25))), 25);
    assert_eq!(claim_limit(Some(&json!(2.9))), 2);
    assert_eq!(claim_limit(Some(&json!("40"))), 40);
    assert_eq!(claim_limit(Some(&json!(" "))), 1);
    assert_eq!(claim_limit(Some(&json!(true))), 1);
    assert_eq!(claim_limit(Some(&json!(-3))), 1);
    assert_eq!(claim_limit(Some(&json!("many"))), 1);
    assert_eq!(claim_limit(Some(&json!([5]))), 1);
    assert_eq!(claim_limit(Some(&json!(1_000_000))), 5000);

    assert_eq!(read_synthetic_limit(None), None);
    assert_eq!(read_synthetic_limit(Some(&json!(null))), None);
    assert_eq!(read_synthetic_limit(Some(&json!(""))), None);
    assert_eq!(read_synthetic_limit(Some(&json!("x"))), None);
    assert_eq!(read_synthetic_limit(Some(&json!(-2))), Some(0));
    assert_eq!(read_synthetic_limit(Some(&json!("3.7"))), Some(3));
    assert_eq!(synthetic_claim_limit(Some(3), 10), Some(3));
    assert_eq!(synthetic_claim_limit(Some(10), 10), None);
    assert_eq!(synthetic_claim_limit(None, 10), None);
}

#[test]
fn reads_reported_versions_and_addresses_as_node_does() {
    assert_eq!(reported_version_of(&json!("x")), None);
    assert_eq!(reported_version_of(&json!({})), None);
    assert_eq!(
        reported_version_of(&json!({"probeCapabilities": []})),
        Some(None)
    );
    assert_eq!(
        reported_version_of(&json!({"probeVersion": "  "})),
        Some(None)
    );
    assert_eq!(reported_version_of(&json!({"probeVersion": 9})), Some(None));
    assert_eq!(
        reported_version_of(&json!({"probeVersion": "v11.05.13+build.7"})),
        Some(Some("11.5.13".to_string()))
    );
    assert_eq!(
        reported_version_of(&json!({"probeVersion": " nightly "})),
        Some(Some("nightly".to_string()))
    );
    assert_eq!(
        canonical_version("1.2.3-rc.1"),
        Some("1.2.3-rc.1".to_string())
    );
    assert_eq!(canonical_version("1.2"), None);
    assert_eq!(canonical_version("1.2.x"), None);
    assert_eq!(canonical_version("12345678901.2.3"), None);
    assert_eq!(canonical_version("1.2.3-"), None);
    assert_eq!(canonical_version("1.2.3+"), None);
    assert_eq!(canonical_address(" 10.0.0.7 ").as_deref(), Some("10.0.0.7"));
    assert_eq!(
        canonical_address("2001:DB8::1").as_deref(),
        Some("2001:db8::1")
    );
    assert_eq!(canonical_address("nowhere"), None);
}

#[test]
fn says_when_the_next_monitor_comes_due() {
    let now = Utc::now();
    assert_eq!(monitors_due_header(None, now), None);
    assert_eq!(
        monitors_due_header(Some(None), now).as_deref(),
        Some("none")
    );
    assert_eq!(
        monitors_due_header(Some(Some(now + Duration::milliseconds(1500))), now).as_deref(),
        Some("1500")
    );
    assert_eq!(
        monitors_due_header(Some(Some(now - Duration::seconds(5))), now).as_deref(),
        Some("0")
    );
    assert_eq!(
        monitors_due_header(Some(Some(now + Duration::days(3))), now).as_deref(),
        Some("86400000")
    );

    let claim = MonitorClaim {
        monitors: vec![json!({}), json!({})],
        monitor_probe_ids: vec![],
        synthetic_claimed: 1,
        checked_again: vec![],
        withheld_reports: vec![],
        handed_out: vec![],
    };
    assert!(!handed_out_everything_due(&claim, 2, None));
    assert!(handed_out_everything_due(&claim, 3, None));
    assert!(!handed_out_everything_due(&claim, 3, Some(1)));
    assert!(handed_out_everything_due(&claim, 3, Some(2)));
}

#[tokio::test]
async fn finds_a_probe_by_the_key_node_stored() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let encrypted = ou_crypto::encrypt(&key, &secret());
    let global = probe(&fx.pool, &encrypted, "Global", true).await?;
    let legacy_key = Uuid::new_v4().to_string();
    let legacy = probe(&fx.pool, &legacy_key, "Legacy", false).await?;

    let found = fx
        .store
        .find_probe_by_key(&global.to_string().to_uppercase(), &key)
        .await?
        .ok_or("the probe holding the key")?;
    assert_eq!(found.id, global.to_string());
    assert!(found.is_global_probe);
    assert_eq!(found.name, "Global");
    assert_eq!(found.project_id, None);
    assert!(fx
        .store
        .find_probe_by_key(&legacy.to_string(), &legacy_key)
        .await?
        .is_some());

    // A project's own probe is found with its project.
    let project_id = project(&fx.pool, Uuid::new_v4()).await?;
    let custom_key = Uuid::new_v4().to_string();
    let custom = probe(
        &fx.pool,
        &ou_crypto::encrypt(&custom_key, &secret()),
        "Custom",
        false,
    )
    .await?;
    sqlx::query(r#"UPDATE "Probe" SET "projectId" = $1 WHERE "_id" = $2"#)
        .bind(project_id)
        .bind(custom)
        .execute(&fx.pool)
        .await?;
    let found = fx
        .store
        .find_probe_by_key(&custom.to_string(), &custom_key)
        .await?
        .ok_or("the project's probe")?;
    assert_eq!(found.project_id, Some(project_id.to_string()));
    assert!(!found.is_global_probe);

    // A wrong key, a key the repository ships, an id no probe has, no id at all.
    assert!(fx
        .store
        .find_probe_by_key(&global.to_string(), "wrong")
        .await?
        .is_none());
    assert!(fx
        .store
        .find_probe_by_key(&global.to_string(), &shipped_key())
        .await?
        .is_none());
    assert!(fx
        .store
        .find_probe_by_key(&Uuid::new_v4().to_string(), &key)
        .await?
        .is_none());
    assert!(fx
        .store
        .find_probe_by_key("not-an-id", &key)
        .await?
        .is_none());

    // A key that cannot be decrypted matches nothing; a deleted probe is no probe.
    let garbled = probe(
        &fx.pool,
        &format!("{}garbled", ou_crypto::ENCRYPTED_VALUE_PREFIX),
        "Garbled",
        true,
    )
    .await?;
    assert!(fx
        .store
        .find_probe_by_key(&garbled.to_string(), "garbled")
        .await?
        .is_none());
    sqlx::query(r#"UPDATE "Probe" SET "deletedAt" = now() WHERE "_id" = $1"#)
        .bind(legacy)
        .execute(&fx.pool)
        .await?;
    assert!(fx
        .store
        .find_probe_by_key(&legacy.to_string(), &legacy_key)
        .await?
        .is_none());

    // A key written under the previous secret is still read (key rotation).
    let rotated_secret = concat!("probe-store-", "rotated").to_string();
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(fx.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let rotated = PgProbeStore::new(
        fx.pool.clone(),
        Arc::new(service),
        rotated_secret,
        Some(secret()),
    );
    assert!(rotated
        .find_probe_by_key(&global.to_string(), &key)
        .await?
        .is_some());
    Ok(())
}

#[tokio::test]
async fn records_a_heartbeat_as_node_does() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let id = probe(&fx.pool, "k", "Beat", true).await?;
    sqlx::query(r#"UPDATE "Probe" SET "reportedVersion" = '9.9.9', "updatedAt" = now() - interval '1 day' WHERE "_id" = $1"#)
        .bind(id)
        .execute(&fx.pool)
        .await?;

    let before = Utc::now() - Duration::seconds(1);
    fx.store
        .record_heartbeat(
            &id.to_string(),
            &ProbeHeartbeat {
                reported_version: None,
                egress_ip_address: Some("203.0.113.9".to_string()),
            },
        )
        .await?;
    let row = sqlx::query(r#"SELECT "lastAlive", "reportedVersion", "egressIpAddress", "updatedAt", "version" FROM "Probe" WHERE "_id" = $1"#)
        .bind(id)
        .fetch_one(&fx.pool)
        .await?;
    let last_alive: DateTime<Utc> = row.try_get("lastAlive")?;
    assert!(last_alive >= before);
    assert_eq!(
        row.try_get::<Option<String>, _>("reportedVersion")?
            .as_deref(),
        Some("9.9.9")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("egressIpAddress")?
            .as_deref(),
        Some("203.0.113.9")
    );
    assert!(row.try_get::<DateTime<Utc>, _>("updatedAt")? >= before);
    // A heartbeat is no edit: the row's version stays.
    assert_eq!(row.try_get::<i32, _>("version")?, 1);

    fx.store
        .record_heartbeat(
            &id.to_string(),
            &ProbeHeartbeat {
                reported_version: Some(None),
                egress_ip_address: Some("not an address".to_string()),
            },
        )
        .await?;
    let row =
        sqlx::query(r#"SELECT "reportedVersion", "egressIpAddress" FROM "Probe" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(row.try_get::<Option<String>, _>("reportedVersion")?, None);
    assert_eq!(
        row.try_get::<Option<String>, _>("egressIpAddress")?
            .as_deref(),
        Some("203.0.113.9")
    );

    fx.store
        .record_heartbeat(
            &id.to_string(),
            &ProbeHeartbeat {
                reported_version: Some(Some("10.0.1".to_string())),
                egress_ip_address: None,
            },
        )
        .await?;
    let version: Option<String> =
        sqlx::query_scalar(r#"SELECT "reportedVersion" FROM "Probe" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(version.as_deref(), Some("10.0.1"));

    // No id, no write.
    fx.store
        .record_heartbeat("nobody", &ProbeHeartbeat::default())
        .await?;
    Ok(())
}

#[tokio::test]
async fn registers_global_probes_as_node_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let registration = GlobalProbeRegistration {
        probe_key: key.clone(),
        name: Some("Frankfurt".to_string()),
        description: Some("First".to_string()),
    };
    assert!(format!("{registration:?}").contains("Frankfurt"));
    assert!(!format!("{registration:?}").contains(&key));

    let made = fx.store.register_global_probe(&registration).await?;
    assert!(made.newly_registered);
    assert_eq!(made.answer()["message"], "Probe registered successfully");
    let id = Uuid::parse_str(&made.id)?;
    let row = sqlx::query(
        r#"SELECT "key", "name", "description", "slug", "probeVersion", "isGlobalProbe",
             "connectionStatus", "shouldAutoEnableProbeOnNewMonitors", "lastAlive", "projectId"
           FROM "Probe" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&fx.pool)
    .await?;
    let stored_key: String = row.try_get("key")?;
    assert!(
        stored_key.starts_with(ou_crypto::ENCRYPTED_VALUE_PREFIX),
        "the key is kept encrypted"
    );
    assert_eq!(
        ou_crypto::decrypt_strict(&stored_key, &secret())
            .ok_or("not encrypted with this secret")?,
        key
    );
    assert_eq!(row.try_get::<String, _>("name")?, "Frankfurt");
    assert_eq!(
        row.try_get::<Option<String>, _>("description")?.as_deref(),
        Some("First")
    );
    assert!(row.try_get::<String, _>("slug")?.starts_with("frankfurt-"));
    assert_eq!(row.try_get::<String, _>("probeVersion")?, "1.0.0");
    assert!(row.try_get::<bool, _>("isGlobalProbe")?);
    assert_eq!(
        row.try_get::<Option<String>, _>("connectionStatus")?
            .as_deref(),
        Some("connected")
    );
    assert!(row.try_get::<bool, _>("shouldAutoEnableProbeOnNewMonitors")?);
    assert!(row
        .try_get::<Option<DateTime<Utc>>, _>("lastAlive")?
        .is_some());
    assert_eq!(row.try_get::<Option<Uuid>, _>("projectId")?, None);
    // The probe it made holds the key it registered with.
    assert!(fx.store.find_probe_by_key(&made.id, &key).await?.is_some());

    // The same key again: the same probe, renamed and alive. That it is back is told by the job
    // that looks for it.
    sqlx::query(r#"UPDATE "Probe" SET "connectionStatus" = 'disconnected' WHERE "_id" = $1"#)
        .bind(id)
        .execute(&fx.pool)
        .await?;
    let again = fx
        .store
        .register_global_probe(&GlobalProbeRegistration {
            probe_key: key.clone(),
            name: Some("Frankfurt 2".to_string()),
            description: Some("Second".to_string()),
        })
        .await?;
    assert_eq!(again.id, made.id);
    assert!(!again.newly_registered);
    assert_eq!(again.answer()["message"], "Probe already registered");
    let row = sqlx::query(
        r#"SELECT "name", "description", "connectionStatus" FROM "Probe" WHERE "_id" = $1"#,
    )
    .bind(id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(row.try_get::<String, _>("name")?, "Frankfurt 2");
    assert_eq!(
        row.try_get::<Option<String>, _>("description")?.as_deref(),
        Some("Second")
    );
    assert_eq!(
        row.try_get::<Option<String>, _>("connectionStatus")?
            .as_deref(),
        Some("disconnected")
    );

    // A same-named global probe still holding a shipped key is taken over by a new key;
    // of two, the one alive last.
    let older = probe(&fx.pool, &shipped_key(), "Tokyo", true).await?;
    let newer = probe(
        &fx.pool,
        &ou_crypto::encrypt(&shipped_key(), &secret()),
        "Tokyo",
        true,
    )
    .await?;
    sqlx::query(r#"UPDATE "Probe" SET "lastAlive" = now() - interval '1 hour' WHERE "_id" = $1"#)
        .bind(older)
        .execute(&fx.pool)
        .await?;
    sqlx::query(r#"UPDATE "Probe" SET "lastAlive" = now() WHERE "_id" = $1"#)
        .bind(newer)
        .execute(&fx.pool)
        .await?;
    let tokyo_key = Uuid::new_v4().to_string();
    let taken = fx
        .store
        .register_global_probe(&GlobalProbeRegistration {
            probe_key: tokyo_key.clone(),
            name: Some("Tokyo".to_string()),
            description: Some("Taken over".to_string()),
        })
        .await?;
    assert_eq!(taken.id, newer.to_string());
    assert!(!taken.newly_registered);
    let description: Option<String> =
        sqlx::query_scalar(r#"SELECT "description" FROM "Probe" WHERE "_id" = $1"#)
            .bind(newer)
            .fetch_one(&fx.pool)
            .await?;
    assert_eq!(description.as_deref(), Some("Taken over"));
    assert!(fx
        .store
        .find_probe_by_key(&taken.id, &tokyo_key)
        .await?
        .is_some());

    // A same-named probe that already holds the key (but is not found by it as a
    // global probe's key would be) is the one taken; none holding a shipped key: a new probe.
    let sydney_key = Uuid::new_v4().to_string();
    probe(&fx.pool, &Uuid::new_v4().to_string(), "Sydney", true).await?;
    let sydney = fx
        .store
        .register_global_probe(&GlobalProbeRegistration {
            probe_key: sydney_key,
            name: Some("Sydney".to_string()),
            description: None,
        })
        .await?;
    assert!(
        sydney.newly_registered,
        "a probe sharing a name is a new probe"
    );

    // Nameless: no takeover is looked for, and a new probe needs a name.
    for name in [None, Some(String::new())] {
        let nameless = fx
            .store
            .register_global_probe(&GlobalProbeRegistration {
                probe_key: Uuid::new_v4().to_string(),
                name,
                description: None,
            })
            .await
            .err()
            .ok_or("a probe without a name is refused")?;
        assert_eq!(
            nameless.to_string(),
            "name is required. Fill in name, then try again."
        );
    }
    // A blank name is a name (Node checks `Boolean(name)`), shared with no one.
    let blank = fx
        .store
        .register_global_probe(&GlobalProbeRegistration {
            probe_key: Uuid::new_v4().to_string(),
            name: Some("   ".to_string()),
            description: None,
        })
        .await?;
    assert!(blank.newly_registered);
    assert!(format!("{:?}", fx.store).starts_with("PgProbeStore"));
    Ok(())
}

/// A probe of a project is not one of the server's own, whatever it is marked as: the server's
/// probe of the same name, or with the same key, registers as a new one. Its key would else be
/// readable by that project.
#[tokio::test]
async fn a_global_probe_does_not_register_as_a_projects_probe() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let project_id = project(&fx.pool, Uuid::new_v4()).await?;
    let same_key = Uuid::new_v4().to_string();
    let kept = |key: &str| ou_crypto::encrypt(key, &secret());
    let of_same_name = probe(&fx.pool, &kept(&shipped_key()), "Tokyo", true).await?;
    let of_same_key = probe(&fx.pool, &kept(&same_key), "Mine", true).await?;
    sqlx::query(r#"UPDATE "Probe" SET "projectId" = $1, "lastAlive" = now()"#)
        .bind(project_id)
        .execute(&fx.pool)
        .await?;

    for (key, name) in [
        (Uuid::new_v4().to_string(), "Tokyo"),
        (same_key, "Frankfurt"),
    ] {
        let registered = fx
            .store
            .register_global_probe(&GlobalProbeRegistration {
                probe_key: key,
                name: Some(name.to_string()),
                description: Some("The server's own".to_string()),
            })
            .await?;
        assert!(registered.newly_registered, "{name}: {registered:?}");
        let project: Option<Uuid> =
            sqlx::query_scalar(r#"SELECT "projectId" FROM "Probe" WHERE "_id" = $1::uuid"#)
                .bind(&registered.id)
                .fetch_one(&fx.pool)
                .await?;
        assert_eq!(project, None, "{name}");
    }
    let untouched: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "Probe"
           WHERE "_id" = ANY($1) AND "projectId" = $2 AND "description" IS NULL"#,
    )
    .bind([of_same_name, of_same_key])
    .bind(project_id)
    .fetch_one(&fx.pool)
    .await?;
    assert_eq!(untouched, 2);
    Ok(())
}

/// A global probe's row says which of its columns the probe sent of itself as it last started:
/// people do not change those (#20673).
#[tokio::test]
async fn a_probe_that_registers_itself_says_what_it_sets_of_itself() -> TestResult {
    let fx = ou_testkit::or_skip!(fixture().await?);
    let added = probe(&fx.pool, &Uuid::new_v4().to_string(), "Office", true).await?;
    let shipped = probe(&fx.pool, &shipped_key(), "Tokyo", true).await?;
    let (frankfurt, tokyo) = (Uuid::new_v4().to_string(), Uuid::new_v4().to_string());
    let both = Some(vec!["name".to_string(), "description".to_string()]);
    let name_alone = Some(vec!["name".to_string()]);

    for (key, name, description, says) in [
        // A new one, the same started again, and one that takes over the row of its name.
        (&frankfurt, Some("Frankfurt"), Some("First"), &both),
        (&frankfurt, Some("Frankfurt"), None, &name_alone),
        (&frankfurt, None, None, &None),
        (&tokyo, Some("Tokyo"), Some("Taken over"), &both),
    ] {
        let registered = fx
            .store
            .register_global_probe(&GlobalProbeRegistration {
                probe_key: key.clone(),
                name: name.map(str::to_string),
                description: description.map(str::to_string),
            })
            .await?;
        assert_eq!(registered.id == shipped.to_string(), *key == tokyo);
        let said = set_by_its_environment(&fx.pool, Uuid::parse_str(&registered.id)?).await?;
        assert_eq!(&said, says, "{name:?}, {description:?}");
    }
    assert_eq!(set_by_its_environment(&fx.pool, added).await?, None);
    Ok(())
}

async fn set_by_its_environment(
    pool: &PgPool,
    probe: Uuid,
) -> Result<Option<Vec<String>>, sqlx::Error> {
    sqlx::query_scalar(r#"SELECT "setByItsEnvironment" FROM "Probe" WHERE "_id" = $1"#)
        .bind(probe)
        .fetch_one(pool)
        .await
}

/// A probe had every monitor of an interval to check at once, at the minutes of its cron (#14333).
/// They are due so one last time after an upgrade. From then on each has its own minute, the same
/// for all its probes, whether the interval is new to the process that hands it out or not.
#[tokio::test]
async fn the_monitors_of_an_interval_are_due_at_their_own_minutes() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status_id = monitor_status(pool, project_id).await?;
    let probes = [
        probe(pool, "k1", "P1", true).await?,
        probe(pool, "k2", "P2", true).await?,
    ];
    let every_15_minutes = "*/15 * * * *";
    let written_out = "0,15,30,45 * * * *";
    let due_before_the_upgrade = Utc::now() - Duration::minutes(1);
    let mut rows = Vec::new();
    // Three for each of the fifteen minutes, by the end of their ids.
    for number in 0..45 {
        let id = Uuid::from_u128((Uuid::new_v4().as_u128() & !0xffff) | number);
        for (id, interval) in [(id, every_15_minutes), (Uuid::new_v4(), written_out)] {
            let seed = MonitorSeed {
                id,
                project_id,
                status_id,
                monitor_type: "Port",
                interval: Some(interval),
                steps: json!(null),
            };
            let monitor = monitor(pool, seed).await?;
            for probe in probes {
                let due = Some(due_before_the_upgrade);
                let row = monitor_probe(pool, project_id, probe, monitor, due).await?;
                rows.push((monitor, interval, row));
            }
        }
    }

    clear_of_the_minute_turn().await;
    let mut by_minute: BTreeMap<(&str, DateTime<Utc>), usize> = BTreeMap::new();
    for probe in probes {
        let probe = probe.to_string();
        assert_eq!(
            fx.store
                .claim_monitors(&probe, 100, None)
                .await?
                .monitors
                .len(),
            90
        );
    }
    for (monitor, interval, row) in rows {
        let (last, next) = pings_of(pool, row).await?;
        let (last, next) = (last.ok_or("handed out")?, next.ok_or("due again")?);
        assert_eq!(Some(next), next_probe_check_after(monitor, interval, last));
        assert!(
            next > last && next <= last + Duration::minutes(15),
            "{next}"
        );
        *by_minute.entry((interval, next)).or_default() += 1;
    }
    let due_at_once = |of: &str| {
        let counts = by_minute
            .iter()
            .filter(|((interval, _), _)| *interval == of);
        counts.map(|(_, count)| *count).collect::<Vec<_>>()
    };
    // Three monitors in each of the next fifteen minutes, by both probes.
    assert_eq!(due_at_once(every_15_minutes), [6; 15]);
    assert_eq!(due_at_once(written_out), [90]);
    Ok(())
}

#[tokio::test]
async fn claims_the_due_monitors_a_probe_may_probe() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let website = node_case("website-default")?;
    let project_id = project(
        pool,
        Uuid::parse_str(
            website["row"]["monitorProjectId"]
                .as_str()
                .unwrap_or_default(),
        )?,
    )
    .await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k1", "P1", true).await?;
    let other_probe = probe(pool, "k2", "P2", true).await?;
    // Its website monitor is on `* * * * *`: nothing may come due again between its claims.
    clear_of_the_minute_turn().await;
    let now = Utc::now();

    // The Node answer's own monitor, due longest.
    let website_monitor = monitor(
        pool,
        MonitorSeed {
            id: Uuid::parse_str(website["row"]["monitorId"].as_str().unwrap_or_default())?,
            project_id,
            status_id: status,
            monitor_type: "Website",
            interval: Some("* * * * *"),
            steps: website["row"]["monitorSteps"].clone(),
        },
    )
    .await?;
    let website_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        website_monitor,
        Some(now - Duration::minutes(10)),
    )
    .await?;

    let seed = |interval: Option<&'static str>| MonitorSeed {
        id: Uuid::new_v4(),
        project_id,
        status_id: status,
        monitor_type: "Port",
        interval,
        steps: json!(null),
    };
    let every_five = monitor(
        pool,
        MonitorSeed {
            steps: port_steps()?,
            ..seed(Some("*/5 * * * *"))
        },
    )
    .await?;
    let every_five_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        every_five,
        Some(now - Duration::minutes(5)),
    )
    .await?;
    let no_interval = monitor(pool, seed(None)).await?;
    let no_interval_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        no_interval,
        Some(now - Duration::minutes(4)),
    )
    .await?;
    let unreadable = monitor(pool, seed(Some("whenever you like"))).await?;
    let unreadable_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        unreadable,
        Some(now - Duration::minutes(3)),
    )
    .await?;
    let cadence = monitor(pool, seed(Some("every 10 minutes"))).await?;
    let cadence_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        cadence,
        Some(now - Duration::minutes(2)),
    )
    .await?;

    // Not handed out: not due yet; another probe's; switched off; archived; paused.
    let later = monitor(pool, seed(Some("* * * * *"))).await?;
    let later_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        later,
        Some(now + Duration::hours(1)),
    )
    .await?;
    monitor_probe(
        pool,
        project_id,
        other_probe,
        later,
        Some(now - Duration::minutes(1)),
    )
    .await?;
    let disabled_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        monitor(pool, seed(None)).await?,
        Some(now - Duration::minutes(1)),
    )
    .await?;
    sqlx::query(r#"UPDATE "MonitorProbe" SET "isEnabled" = false WHERE "_id" = $1"#)
        .bind(disabled_row)
        .execute(pool)
        .await?;
    let paused = monitor(pool, seed(None)).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "disableActiveMonitoring" = true WHERE "_id" = $1"#)
        .bind(paused)
        .execute(pool)
        .await?;
    monitor_probe(
        pool,
        project_id,
        probe_id,
        paused,
        Some(now + Duration::minutes(30)),
    )
    .await?;

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 100, None)
        .await?;
    assert_eq!(
        claim.monitor_probe_ids,
        vec![
            website_row.to_string(),
            every_five_row.to_string(),
            no_interval_row.to_string(),
            unreadable_row.to_string(),
            cadence_row.to_string(),
        ]
    );
    assert_eq!(claim.synthetic_claimed, 0);

    // What Node answers for its own row is what the probe is handed.
    assert_eq!(claim.monitors[0], website["probeAnswer"]);
    assert_eq!(claim.monitors[2]["monitorSteps"], Value::Null);
    assert_eq!(claim.monitors[2]["monitoringInterval"], Value::Null);
    assert_eq!(claim.monitors[1]["monitoringInterval"], "*/5 * * * *");

    // Each claimed row is handed out now, and next on its schedule.
    let (last, next) = pings_of(pool, every_five_row).await?;
    let last = last.ok_or("handed out")?;
    assert!(last >= now - Duration::seconds(1));
    let scheduled = next_probe_check_after(every_five, "*/5 * * * *", last);
    assert_eq!(next, scheduled);
    for row in [no_interval_row, unreadable_row] {
        let (last, next) = pings_of(pool, row).await?;
        assert_eq!(next, last.map(|last| last + Duration::minutes(1)));
    }
    let (last, next) = pings_of(pool, cadence_row).await?;
    assert_eq!(
        next,
        last.and_then(|last| next_probe_check_after(cadence, "*/10 * * * *", last))
    );
    assert_eq!(pings_of(pool, later_row).await?.0, None);

    // The probe steps made from the stored steps are kept on the monitor.
    let kept = sqlx::query(
        r#"SELECT "probeMonitorSteps", "probeMonitorStepsVersion" FROM "Monitor" WHERE "_id" = $1"#,
    )
    .bind(website_monitor)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        kept.try_get::<Option<Value>, _>("probeMonitorSteps")?,
        Some(website["derivedProbeMonitorSteps"].clone())
    );
    assert_eq!(
        kept.try_get::<Option<i32>, _>("probeMonitorStepsVersion")?,
        Some(PROBE_MONITOR_STEPS_VERSION)
    );

    // Nothing is due again until its next run.
    assert!(fx
        .store
        .claim_monitors(&probe_id.to_string(), 100, None)
        .await?
        .monitors
        .is_empty());

    // Due again, it is handed out from the kept steps, as before; the schedule
    // the first claim read is written by the claim's own statement now.
    sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = now() - interval '1 minute' WHERE "_id" = ANY($1)"#)
        .bind(vec![website_row, every_five_row])
        .execute(pool)
        .await?;
    let second = fx
        .store
        .claim_monitors(&probe_id.to_string(), 100, None)
        .await?;
    assert_eq!(second.monitors[0], website["probeAnswer"]);
    let (last, next) = pings_of(pool, every_five_row).await?;
    assert_eq!(
        next,
        last.and_then(|last| next_probe_check_after(every_five, "*/5 * * * *", last))
    );

    // When it next comes due: the earliest of the rows it may be handed.
    let next_due = fx
        .store
        .next_probe_due_at(&probe_id.to_string(), now)
        .await?
        .ok_or("a monitor comes due")?;
    let earliest: DateTime<Utc> = sqlx::query_scalar(
        r#"SELECT min("nextPingAt") FROM "MonitorProbe" WHERE "probeId" = $1 AND "isEnabled" = true AND "monitorId" <> $2"#,
    )
    .bind(probe_id)
    .bind(paused)
    .fetch_one(pool)
    .await?;
    assert_eq!(next_due, earliest);
    let due = fx
        .store
        .monitors_due_after_claim(&probe_id.to_string(), now, &second, 100, None)
        .await;
    assert_eq!(due, Some(Some(earliest)));
    assert_eq!(
        fx.store
            .monitors_due_after_claim(&probe_id.to_string(), now, &second, 1, None)
            .await,
        None
    );
    assert_eq!(fx.store.next_probe_due_at("nobody", now).await?, None);
    assert_eq!(
        fx.store
            .next_probe_due_at(&other_probe.to_string(), now + Duration::days(1))
            .await?,
        None
    );
    assert!(fx
        .store
        .claim_monitors("nobody", 100, None)
        .await?
        .monitors
        .is_empty());
    Ok(())
}

/// A monitor keeps each schedule that its save accepts, and is handed out at that schedule's times.
#[tokio::test]
async fn a_claimed_monitor_is_due_again_when_its_schedule_says() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status_id = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k1", "P1", true).await?;
    let mut rows = Vec::new();
    for schedule in [
        "@hourly",
        "@weekly",
        "0 0 9 ? * MON",
        "0 9 L * *",
        "0 9 * * FRI#2",
    ] {
        let seed = MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id,
            monitor_type: "Port",
            interval: Some(schedule),
            steps: Value::Null,
        };
        let monitor_id = monitor(pool, seed).await?;
        rows.push(monitor_probe(pool, project_id, probe_id, monitor_id, None).await?);
    }
    // The second claim knows the schedules, and writes the next times in its own statement.
    for claim in ["first", "second"] {
        sqlx::query(r#"UPDATE "MonitorProbe" SET "nextPingAt" = $1"#)
            .bind(Utc::now() - Duration::minutes(1))
            .execute(pool)
            .await?;
        let probe_id = probe_id.to_string();
        let claimed = fx.store.claim_monitors(&probe_id, 100, None).await?;
        assert_eq!(claimed.monitors.len(), rows.len(), "{claim}");
        let mut due = Vec::new();
        for row in &rows {
            let (last, next) = pings_of(pool, *row).await?;
            due.push((last.ok_or("not handed out")?, next.ok_or("never again")?));
        }
        let (last, hourly) = due[0];
        assert!(hourly - last <= Duration::hours(1), "{claim}: {hourly}");
        assert_eq!((hourly.minute(), hourly.second()), (0, 0), "{claim}");
        let days: Vec<_> = due[1..]
            .iter()
            .map(|(_, next)| (next.weekday(), next.hour(), next.minute()))
            .collect();
        assert_eq!(days[0], (Weekday::Sun, 0, 0), "{claim}");
        assert_eq!(days[1], (Weekday::Mon, 9, 0), "{claim}");
        assert_eq!(days[3], (Weekday::Fri, 9, 0), "{claim}");
        let (last_day, second_friday) = (due[3].1, due[4].1);
        assert_eq!(
            (last_day + Duration::days(1)).day(),
            1,
            "{claim}: {last_day}"
        );
        assert!(
            (8..=14).contains(&second_friday.day()),
            "{claim}: {second_friday}"
        );
    }
    Ok(())
}

#[tokio::test]
async fn claims_no_more_than_asked_and_skips_rows_another_claim_holds() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    // The row the first claim takes is on `* * * * *`: the second claim must come before it is
    // due again.
    clear_of_the_minute_turn().await;
    let now = Utc::now();
    let mut rows = Vec::new();
    for minutes in [30, 20, 10] {
        let id = monitor(
            pool,
            MonitorSeed {
                id: Uuid::new_v4(),
                project_id,
                status_id: status,
                monitor_type: "Ping",
                interval: Some("* * * * *"),
                steps: json!(null),
            },
        )
        .await?;
        rows.push(
            monitor_probe(
                pool,
                project_id,
                probe_id,
                id,
                Some(now - Duration::minutes(minutes)),
            )
            .await?,
        );
    }

    // Another claim holds the oldest row: this one steps past it.
    let mut held = pool.begin().await?;
    sqlx::query(r#"SELECT 1 FROM "MonitorProbe" WHERE "_id" = $1 FOR NO KEY UPDATE"#)
        .bind(rows[0])
        .execute(&mut *held)
        .await?;
    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 1, None)
        .await?;
    assert_eq!(claim.monitor_probe_ids, vec![rows[1].to_string()]);
    held.rollback().await?;

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 5, None)
        .await?;
    assert_eq!(
        claim.monitor_probe_ids,
        vec![rows[0].to_string(), rows[2].to_string()]
    );
    Ok(())
}

/// It cost each monitor of the claim its turn, a daily one a whole day (#17769).
#[tokio::test]
async fn a_monitor_is_still_due_when_a_read_after_its_claim_failed() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let with_a_secret = port_steps()?
        .to_string()
        .replace("127.0.0.1", "{{monitorSecrets.host}}");
    let daily = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: monitor_status(pool, project_id).await?,
            monitor_type: "Port",
            interval: Some("0 0 * * *"),
            steps: serde_json::from_str(&with_a_secret)?,
        },
    )
    .await?;
    let due_since = Utc::now() - Duration::minutes(10);
    let row = monitor_probe(pool, project_id, probe_id, daily, Some(due_since)).await?;
    let before = pings_of(pool, row).await?;
    let probe_id = probe_id.to_string();

    // The first read after a claim, and the last.
    for (table, column) in [
        ("Monitor", "probeMonitorStepsVersion"),
        ("MonitorSecret", "secretValue"),
    ] {
        let rename = |from: &str, to: &str| {
            sqlx::AssertSqlSafe(format!(
                r#"ALTER TABLE "{table}" RENAME COLUMN "{from}" TO "{to}""#
            ))
        };
        sqlx::query(rename(column, "away")).execute(pool).await?;
        let claim = fx.store.claim_monitors(&probe_id, 10, None).await;
        assert!(claim.is_err(), "{table}: {claim:?}");
        assert_eq!(pings_of(pool, row).await?, before, "{table}");
        sqlx::query(rename("away", column)).execute(pool).await?;
    }

    let claim = fx.store.claim_monitors(&probe_id, 10, None).await?;
    assert_eq!(claim.monitor_probe_ids, vec![row.to_string()]);
    let (_, next) = pings_of(pool, row).await?;
    assert!(next > Some(Utc::now()), "{next:?}");
    Ok(())
}

#[tokio::test]
async fn limits_the_synthetic_monitors_a_claim_hands_out() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let now = Utc::now();
    let mut synthetic_rows = Vec::new();
    let mut other_rows = Vec::new();
    for (minutes, monitor_type) in [
        (50, "Synthetic Monitor"),
        (40, "Synthetic Monitor"),
        (30, "API"),
        (20, "Synthetic Monitor"),
        (10, "API"),
    ] {
        let id = monitor(
            pool,
            MonitorSeed {
                id: Uuid::new_v4(),
                project_id,
                status_id: status,
                monitor_type,
                interval: Some("* * * * *"),
                steps: json!(null),
            },
        )
        .await?;
        let row = monitor_probe(
            pool,
            project_id,
            probe_id,
            id,
            Some(now - Duration::minutes(minutes)),
        )
        .await?;
        if monitor_type == "API" {
            other_rows.push(row);
        } else {
            synthetic_rows.push(row);
        }
    }

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 4, Some(1))
        .await?;
    assert_eq!(
        claim.monitor_probe_ids,
        vec![
            synthetic_rows[0].to_string(),
            other_rows[0].to_string(),
            other_rows[1].to_string()
        ]
    );
    assert_eq!(claim.synthetic_claimed, 1);
    assert!(!handed_out_everything_due(&claim, 4, Some(1)));
    Ok(())
}

#[tokio::test]
async fn sets_aside_due_rows_nothing_may_probe() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let blocked_project = project(pool, Uuid::new_v4()).await?;
    let lapsed_project = project(pool, Uuid::new_v4()).await?;
    sqlx::query(r#"UPDATE "Project" SET "isBlocked" = true WHERE "_id" = $1"#)
        .bind(blocked_project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .bind(lapsed_project)
    .execute(pool)
    .await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let now = Utc::now();
    let seeded = |project_id: Uuid, status_id: Uuid| MonitorSeed {
        id: Uuid::new_v4(),
        project_id,
        status_id,
        monitor_type: "Ping",
        interval: Some("* * * * *"),
        steps: json!(null),
    };

    let status = monitor_status(pool, project_id).await?;
    let archived = monitor(pool, seeded(project_id, status)).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(archived)
        .execute(pool)
        .await?;
    let archived_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        archived,
        Some(now - Duration::minutes(30)),
    )
    .await?;
    let blocked = monitor(
        pool,
        seeded(
            blocked_project,
            monitor_status(pool, blocked_project).await?,
        ),
    )
    .await?;
    let blocked_row = monitor_probe(
        pool,
        blocked_project,
        probe_id,
        blocked,
        Some(now - Duration::minutes(25)),
    )
    .await?;
    let lapsed = monitor(
        pool,
        seeded(lapsed_project, monitor_status(pool, lapsed_project).await?),
    )
    .await?;
    let lapsed_row = monitor_probe(
        pool,
        lapsed_project,
        probe_id,
        lapsed,
        Some(now - Duration::minutes(20)),
    )
    .await?;
    let unscheduled = monitor(pool, seeded(project_id, status)).await?;
    let unscheduled_row = monitor_probe(pool, project_id, probe_id, unscheduled, None).await?;
    let probeable = monitor(pool, seeded(project_id, status)).await?;
    let probeable_row = monitor_probe(
        pool,
        project_id,
        probe_id,
        probeable,
        Some(now - Duration::minutes(10)),
    )
    .await?;

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 10, None)
        .await?;
    assert_eq!(claim.monitor_probe_ids, vec![probeable_row.to_string()]);

    // The due rows it stepped over wait 15 to 20 minutes; the one with no next check is due now.
    for row in [archived_row, blocked_row, lapsed_row] {
        let next = pings_of(pool, row).await?.1.ok_or("set aside")?;
        assert!(
            next >= now + Duration::minutes(15) - Duration::seconds(5),
            "{row}: {next}"
        );
        assert!(
            next <= now + Duration::minutes(20) + Duration::seconds(30),
            "{row}: {next}"
        );
    }
    let made_due = pings_of(pool, unscheduled_row).await?.1.ok_or("made due")?;
    assert!(made_due <= Utc::now());

    // Pending work counts the probeable due rows only.
    assert_eq!(
        fx.store
            .count_pending_work(&probe_id.to_string(), Utc::now())
            .await?,
        1
    );
    Ok(())
}

#[tokio::test]
async fn counts_the_work_due_to_a_probe() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let project_probe = probe(pool, "k2", "Project probe", false).await?;
    let now = Utc::now();
    for minutes in [3, 2, -60] {
        let id = monitor(
            pool,
            MonitorSeed {
                id: Uuid::new_v4(),
                project_id,
                status_id: status,
                monitor_type: "Ping",
                interval: None,
                steps: json!(null),
            },
        )
        .await?;
        monitor_probe(
            pool,
            project_id,
            probe_id,
            id,
            Some(now - Duration::minutes(minutes)),
        )
        .await?;
    }
    // Two devices due to the global probe, one not yet; one on another project's probe is not pollable.
    for (minutes, probe_id) in [
        (5, probe_id),
        (1, probe_id),
        (-30, probe_id),
        (5, project_probe),
    ] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDevice" ("_id", "version", "projectId", "name", "slug", "hostname", "probeId", "nextPollAt")
               VALUES ($1, 1, $2, $3, $4, '10.0.0.1', $5, $6)"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(format!("Device {id}"))
        .bind(format!("device-{id}"))
        .bind(probe_id)
        .bind(now - Duration::minutes(minutes))
        .execute(pool)
        .await?;
    }
    assert_eq!(
        fx.store
            .count_pending_work(&probe_id.to_string(), now)
            .await?,
        4
    );
    assert_eq!(
        fx.store
            .count_pending_work(&project_probe.to_string(), now)
            .await?,
        0
    );
    assert_eq!(fx.store.count_pending_work("nobody", now).await?, 0);
    Ok(())
}

#[tokio::test]
async fn counts_no_further_than_the_cap() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let monitor_id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: status,
            monitor_type: "Ping",
            interval: None,
            steps: json!(null),
        },
    )
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
           SELECT 1, $1, $2, $3, now() - interval '1 minute' FROM generate_series(1, 10001)"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_id)
    .execute(pool)
    .await?;
    assert_eq!(
        fx.store
            .count_pending_work(&probe_id.to_string(), Utc::now())
            .await?,
        10_000
    );
    Ok(())
}

#[tokio::test]
async fn claims_monitor_tests_as_node_does() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let other_probe = probe(pool, "k2", "P2", true).await?;
    let monitor_id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: status,
            monitor_type: "Port",
            interval: None,
            steps: json!(null),
        },
    )
    .await?;
    let steps = port_steps()?;
    let insert = |probe_id: Uuid, monitor_id: Option<Uuid>, age_minutes: i64, in_queue: bool| {
        let pool = pool.clone();
        let steps = steps.clone();
        async move {
            let id = Uuid::new_v4();
            sqlx::query(
                r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId",
                     "monitorId", "monitorSteps", "isInQueue", "createdAt", "updatedAt")
                   VALUES ($1, 1, $2, 'Port', $3, $4, $5, $6, now() - make_interval(mins => $7::int), now() - make_interval(mins => $7::int))"#,
            )
            .bind(id)
            .bind(project_id)
            .bind(probe_id)
            .bind(monitor_id)
            .bind(steps)
            .bind(in_queue)
            .bind(age_minutes as i32)
            .execute(&pool)
            .await
            .map(|_| id)
        }
    };
    let queued = insert(probe_id, Some(monitor_id), 5, true).await?;
    let stale = insert(probe_id, None, 30, false).await?;
    let recent_claim = insert(probe_id, None, 2, false).await?;
    let answered = insert(probe_id, None, 40, true).await?;
    sqlx::query(r#"UPDATE "MonitorTest" SET "monitorStepProbeResponse" = '{}' WHERE "_id" = $1"#)
        .bind(answered)
        .execute(pool)
        .await?;
    insert(other_probe, None, 50, true).await?;

    let tests = fx
        .store
        .claim_monitor_tests(&probe_id.to_string(), 100)
        .await?;
    let ids: Vec<&str> = tests
        .iter()
        .filter_map(|test| test["_id"].as_str())
        .collect();
    assert_eq!(ids, vec![stale.to_string(), queued.to_string()]);
    assert_eq!(tests[0]["monitorId"], Value::Null);
    assert_eq!(
        tests[1]["monitorId"],
        json!({"_type": "ObjectID", "value": monitor_id.to_string()})
    );
    assert_eq!(
        tests[1]["projectId"],
        json!({"_type": "ObjectID", "value": project_id.to_string()})
    );
    assert_eq!(tests[1]["monitorType"], "Port");
    assert_eq!(
        tests[1]["monitorSteps"],
        ou_monitor::claimed_monitor::read_test_steps(&steps)
    );

    let in_queue: Vec<bool> = sqlx::query_scalar(
        r#"SELECT "isInQueue" FROM "MonitorTest" WHERE "_id" = ANY($1) ORDER BY "createdAt""#,
    )
    .bind(vec![queued, stale, recent_claim])
    .fetch_all(pool)
    .await?;
    assert_eq!(in_queue, vec![false, false, false]);

    // Claimed: not handed out again until it is stale.
    assert!(fx
        .store
        .claim_monitor_tests(&probe_id.to_string(), 100)
        .await?
        .is_empty());
    assert!(fx
        .store
        .claim_monitor_tests("nobody", 100)
        .await?
        .is_empty());
    Ok(())
}

/// A step that was stored with a browser twice, as somebody wrote it, and a test of one: a probe
/// of an earlier release runs the script for each pair of the names.
#[tokio::test]
async fn hands_out_each_browser_and_screen_size_of_a_monitor_and_of_a_test_once() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let monitor_type = "Synthetic Monitor";
    let steps = json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": {
                "id": "s",
                "customCode": "return 1;",
                "browserTypes": ["Firefox", "Firefox", "Chromium", "Firefox"],
                "screenSizeTypes": ["Mobile", "Mobile"],
            }
        }] }
    });
    let monitor_id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: monitor_status(pool, project_id).await?,
            monitor_type,
            interval: Some("* * * * *"),
            steps: steps.clone(),
        },
    )
    .await?;
    let due = Some(Utc::now() - Duration::minutes(1));
    monitor_probe(pool, project_id, probe_id, monitor_id, due).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId",
             "monitorSteps", "isInQueue")
           VALUES ($1, 1, $2, $3, $4, $5, true)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(monitor_type)
    .bind(probe_id)
    .bind(steps)
    .execute(pool)
    .await?;

    let (probe_id, asked) = (probe_id.to_string(), json!({}));
    let claim = fx
        .store
        .claim_monitors_for_request(&probe_id, 10, None, &asked)
        .await?;
    let (tests, _, _) = fx
        .store
        .claim_monitor_tests_for_request(&probe_id, 10, &asked)
        .await?;
    for handed_out in [claim.monitors, tests] {
        assert_eq!(handed_out.len(), 1);
        let step = &handed_out[0]["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"];
        assert_eq!(step["browserTypes"], json!(["Firefox", "Chromium"]));
        assert_eq!(step["screenSizeTypes"], json!(["Mobile"]));
    }
    Ok(())
}

/// A project's own probe, whatever it is marked as, runs the tests of that project, also where a
/// test of another one was stored with its ID. A probe that OneUptime gives every project runs
/// them all.
#[tokio::test]
async fn a_projects_probe_runs_no_monitor_test_of_another_project() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let ours = project(pool, Uuid::new_v4()).await?;
    let theirs = project(pool, Uuid::new_v4()).await?;
    let own = probe(pool, "k", "P", false).await?;
    let marked_global = probe(pool, "k1", "P1", true).await?;
    sqlx::query(r#"UPDATE "Probe" SET "projectId" = $1"#)
        .bind(ours)
        .execute(pool)
        .await?;
    let of_everybody = probe(pool, "k2", "P2", true).await?;
    for (probe_id, runs_for) in [
        (own, vec![ours]),
        (marked_global, vec![ours]),
        (of_everybody, vec![ours, theirs]),
    ] {
        for (age_minutes, project_id) in [(2, ours), (1, theirs)] {
            sqlx::query(
                r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId",
                     "monitorSteps", "isInQueue", "createdAt")
                   VALUES (gen_random_uuid(), 1, $1, 'Port', $2, $3, true, now() - make_interval(mins => $4::int))"#,
            )
            .bind(project_id)
            .bind(probe_id)
            .bind(port_steps()?)
            .bind(age_minutes)
            .execute(pool)
            .await?;
        }
        let claimed = fx
            .store
            .claim_monitor_tests(&probe_id.to_string(), 100)
            .await?;
        let projects: Vec<Value> = claimed
            .iter()
            .map(|test| test["projectId"]["value"].clone())
            .collect();
        assert_eq!(json!(projects), json!(runs_for));
    }
    Ok(())
}

#[tokio::test]
async fn keeps_probe_steps_only_on_the_row_version_they_were_made_from() -> TestResult {
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: status,
            monitor_type: "Port",
            interval: None,
            steps: port_steps()?,
        },
    )
    .await?;
    let row_version: String =
        sqlx::query_scalar(r#"SELECT xmin::text FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(fx.store.keep_probe_monitor_steps(&[]).await?, 0);
    assert_eq!(
        fx.store
            .keep_probe_monitor_steps(&[(id, "1".to_string(), json!({"stale": true}))])
            .await?,
        0
    );
    assert_eq!(
        fx.store
            .keep_probe_monitor_steps(&[(id, row_version, json!({"kept": true}))])
            .await?,
        1
    );
    let kept: Option<Value> =
        sqlx::query_scalar(r#"SELECT "probeMonitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(kept, Some(json!({"kept": true})));
    Ok(())
}

#[tokio::test]
async fn leaves_the_probe_steps_a_newer_release_keeps_alone() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let website = node_case("website-default")?;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    // A schedule nothing can read falls back to a one-minute cadence.
    let id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: status,
            monitor_type: "Website",
            interval: Some("whenever it suits"),
            steps: website["row"]["monitorSteps"].clone(),
        },
    )
    .await?;
    sqlx::query(r#"UPDATE "Monitor" SET "probeMonitorStepsVersion" = $1 WHERE "_id" = $2"#)
        .bind(PROBE_MONITOR_STEPS_VERSION + 1)
        .bind(id)
        .execute(pool)
        .await?;
    let row = monitor_probe(
        pool,
        project_id,
        probe_id,
        id,
        Some(Utc::now() - Duration::minutes(1)),
    )
    .await?;

    let claimed_at = Utc::now();
    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 10, None)
        .await?;
    assert_eq!(claim.monitors.len(), 1);
    assert_eq!(
        claim.monitors[0]["monitorSteps"],
        website["probeAnswer"]["monitorSteps"]
    );
    let kept: Option<Value> =
        sqlx::query_scalar(r#"SELECT "probeMonitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(kept, None, "a newer release makes its own");
    let (_, next) = pings_of(pool, row).await?;
    let next = next.ok_or("a next ping")?;
    assert!(next > claimed_at);
    assert!(next <= Utc::now() + Duration::minutes(1));
    Ok(())
}

/// Makes every write of `table` matching `when` fail, as a database refusing it would.
async fn refuse_writes(pool: &PgPool, table: &str, when: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION "refuseWrite"() RETURNS trigger AS $body$
           BEGIN RAISE EXCEPTION 'refused for the test'; END
           $body$ LANGUAGE plpgsql"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TRIGGER "refuseWrite" BEFORE UPDATE ON "{table}"
           FOR EACH ROW WHEN ({when}) EXECUTE FUNCTION "refuseWrite"()"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn hands_out_monitors_whose_probe_steps_cannot_be_kept() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let website = node_case("website-default")?;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let id = monitor(
        pool,
        MonitorSeed {
            id: Uuid::new_v4(),
            project_id,
            status_id: status,
            monitor_type: "Website",
            interval: Some("* * * * *"),
            steps: website["row"]["monitorSteps"].clone(),
        },
    )
    .await?;
    monitor_probe(
        pool,
        project_id,
        probe_id,
        id,
        Some(Utc::now() - Duration::minutes(1)),
    )
    .await?;
    refuse_writes(pool, "Monitor", "true").await?;

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 10, None)
        .await?;
    assert_eq!(claim.monitors.len(), 1);
    assert_eq!(
        claim.monitors[0]["monitorSteps"],
        website["probeAnswer"]["monitorSteps"]
    );
    let kept: Option<Value> =
        sqlx::query_scalar(r#"SELECT "probeMonitorSteps" FROM "Monitor" WHERE "_id" = $1"#)
            .bind(id)
            .fetch_one(pool)
            .await?;
    assert_eq!(kept, None, "made again by the next claim");
    Ok(())
}

#[tokio::test]
async fn hands_out_monitors_when_setting_aside_fails() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let seed = || MonitorSeed {
        id: Uuid::new_v4(),
        project_id,
        status_id: status,
        monitor_type: "Ping",
        interval: Some("* * * * *"),
        steps: json!(null),
    };
    let archived = monitor(pool, seed()).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(archived)
        .execute(pool)
        .await?;
    let due = Utc::now() - Duration::minutes(5);
    let archived_row = monitor_probe(pool, project_id, probe_id, archived, Some(due)).await?;
    let probeable = monitor(pool, seed()).await?;
    let probeable_row =
        monitor_probe(pool, project_id, probe_id, probeable, Some(Utc::now())).await?;
    refuse_writes(
        pool,
        "MonitorProbe",
        r#"NEW."nextPingAt" > now() + interval '10 minutes'"#,
    )
    .await?;

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 10, None)
        .await?;
    assert_eq!(claim.monitor_probe_ids, vec![probeable_row.to_string()]);
    let (_, next) = pings_of(pool, archived_row).await?;
    assert_eq!(
        next.map(|at| at.timestamp_millis()),
        Some(due.timestamp_millis()),
        "left due for the next claim"
    );
    Ok(())
}

#[tokio::test]
async fn sets_aside_in_rounds_of_five_hundred() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let pool = &fx.pool;
    let project_id = project(pool, Uuid::new_v4()).await?;
    let status = monitor_status(pool, project_id).await?;
    let probe_id = probe(pool, "k", "P", true).await?;
    let seed = || MonitorSeed {
        id: Uuid::new_v4(),
        project_id,
        status_id: status,
        monitor_type: "Ping",
        interval: Some("* * * * *"),
        steps: json!(null),
    };
    let archived = monitor(pool, seed()).await?;
    sqlx::query(r#"UPDATE "Monitor" SET "isArchived" = true WHERE "_id" = $1"#)
        .bind(archived)
        .execute(pool)
        .await?;
    let probeable = monitor(pool, seed()).await?;
    for (monitor_id, next_ping_at) in [
        (archived, Some(Utc::now() - Duration::minutes(10))),
        (probeable, None),
    ] {
        sqlx::query(
            r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
               SELECT 1, $1, $2, $3, $4 FROM generate_series(1, 500)"#,
        )
        .bind(project_id)
        .bind(probe_id)
        .bind(monitor_id)
        .bind(next_ping_at)
        .execute(pool)
        .await?;
    }

    let claim = fx
        .store
        .claim_monitors(&probe_id.to_string(), 10, None)
        .await?;
    assert!(claim.monitors.is_empty());
    let set_aside: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorProbe"
           WHERE "monitorId" = $1 AND "nextPingAt" > now() + interval '14 minutes'"#,
    )
    .bind(archived)
    .fetch_one(pool)
    .await?;
    // A full round of 500 is followed by one that finds nothing left.
    assert_eq!(set_aside, 500);
    let unscheduled: i64 = sqlx::query_scalar(
        r#"SELECT COUNT(*) FROM "MonitorProbe" WHERE "monitorId" = $1 AND "nextPingAt" IS NULL"#,
    )
    .bind(probeable)
    .fetch_one(pool)
    .await?;
    assert_eq!(unscheduled, 0);
    Ok(())
}

#[tokio::test]
async fn fails_where_node_fails_when_the_database_is_gone() -> TestResult {
    ou_testkit::trace_everything();
    let Some(fx) = fixture().await? else {
        return Ok(());
    };
    let probe_id = probe(&fx.pool, "k", "P", true).await?.to_string();
    fx.pool.close().await;

    // When the next monitor comes due is left unsaid; the probe asks again.
    let due = fx
        .store
        .monitors_due_after_claim(&probe_id, Utc::now(), &MonitorClaim::default(), 10, None)
        .await;
    assert_eq!(due, None);
    let failed = fx
        .store
        .claim_monitors(&probe_id, 10, None)
        .await
        .err()
        .ok_or("the claim fails")?;
    assert!(failed
        .to_string()
        .starts_with("The probes' database could not be read or written"));
    Ok(())
}

const NODE_VALUES: &str = include_str!("../fixtures/node_probe_values.json");

#[test]
fn reads_addresses_and_versions_as_node_reads_them() -> TestResult {
    let values: Value = serde_json::from_str(NODE_VALUES)?;
    for case in values["canonicalAddress"].as_array().ok_or("addresses")? {
        let input = case[0].as_str().ok_or("an address")?;
        assert_eq!(
            canonical_address(input)
                .map(Value::String)
                .unwrap_or(Value::Null),
            case[1],
            "{input}"
        );
    }
    for case in values["canonicalVersion"].as_array().ok_or("versions")? {
        let input = case[0].as_str().ok_or("a version")?;
        assert_eq!(
            canonical_version(input)
                .map(Value::String)
                .unwrap_or(Value::Null),
            case[1],
            "{input}"
        );
    }
    for case in values["reportedVersion"].as_array().ok_or("reports")? {
        let report = &case[1];
        let expected = (report["isReported"] == true)
            .then(|| report["version"].as_str().map(ToString::to_string));
        assert_eq!(reported_version_of(&case[0]), expected, "{}", case[0]);
    }
    Ok(())
}

#[test]
fn answers_failures_as_nodes_error_handler_does() {
    let refused = ou_monitor::probe_store::ProbeStoreError::Write(ou_db_pg::DbError::BadData(
        "name is required. Fill in name, then try again.".to_string(),
    ));
    let answer = refused.to_wire_error();
    assert_eq!(answer.status, 400);
    assert_eq!(
        Value::Object(answer.body),
        json!({"error": "name is required. Fill in name, then try again."})
    );
    for failed in [
        ou_monitor::probe_store::ProbeStoreError::Write(ou_db_pg::DbError::Database(
            "relation \"Probe\" does not exist".to_string(),
        )),
        ou_monitor::probe_store::ProbeStoreError::Database(sqlx::Error::PoolClosed),
    ] {
        let answer = failed.to_wire_error();
        assert_eq!(answer.status, 500);
        assert_eq!(
            Value::Object(answer.body),
            json!({"error": "The server ran into a problem it could not explain, so this did not finish. Try again in a moment."})
        );
    }
}
