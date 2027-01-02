//! The SNMPv3 users that `POST /probe/snmp-trap/receiver` gives a probe (#17351), read by the
//! rules of the probes in the field: those of the Node releases, which are upgraded by hand and
//! often weeks after the server, and those of the first Rust release.

use super::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};
use axum::http::StatusCode;
use axum::Router;
use ou_cache::CacheBackend;
use ou_db_pg::{find_table, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::probe_heartbeat::ProbeHeartbeatStores;
use ou_ingest::probe_ingest::{self, ProbeIngestState};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::net::IpAddr;
use std::sync::Arc;
use uuid::Uuid;

pub(super) type Fallible<T> = Result<T, Box<dyn Error + Send + Sync>>;

/// A user as the probe of Node 18.8.0 takes it, or none when it leaves the entry out
/// (`SnmpTrapReceiverUtil.sanitizeUser` of `Common/Types/Probe/SnmpTrapReceiver.ts`).
fn as_the_node_probe_reads_it(entry: &Value) -> Option<Value> {
    let text = |key: &str| entry[key].as_str().filter(|text| !text.is_empty());
    let one_of = |key: &str, names: &[&str]| {
        text(key)
            .filter(|name| names.contains(name))
            .map(ToString::to_string)
    };
    let user_name = text("userName").filter(|name| name.encode_utf16().count() <= 32)?;
    let level = one_of("securityLevel", &["noAuthNoPriv", "authNoPriv", "authPriv"])?;
    let addresses: Vec<&Value> = entry["addresses"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|address| {
            address
                .as_str()
                .is_some_and(|text| text.parse::<IpAddr>().is_ok())
        })
        .collect();
    let mut user = Map::new();
    user.insert("userName".to_string(), json!(user_name));
    user.insert("securityLevel".to_string(), json!(level));
    user.insert("addresses".to_string(), json!(addresses));
    if entry["heldBy"]["projectIds"]
        .as_array()
        .is_some_and(|ids| !ids.is_empty())
    {
        user.insert("heldBy".to_string(), entry["heldBy"].clone());
    }
    if level != "noAuthNoPriv" {
        let protocol = one_of("authProtocol", &["MD5", "SHA", "SHA256", "SHA512"])?;
        user.insert("authProtocol".to_string(), json!(protocol));
        user.insert("authKey".to_string(), json!(text("authKey")?));
    }
    if level == "authPriv" {
        let protocol = one_of("privProtocol", &["DES", "AES", "AES256"])?;
        user.insert("privProtocol".to_string(), json!(protocol));
        user.insert("privKey".to_string(), json!(text("privKey")?));
    }
    Some(Value::Object(user))
}

/// A project with a probe, and rows saved in it as the API saves them.
pub(super) struct Fleet {
    pub(super) pool: PgPool,
    state: ProbeIngestState,
    pub(super) router: Router,
    service: PgService,
    pub(super) project_id: Uuid,
    pub(super) probe_id: Uuid,
    pub(super) probe_key: String,
}

impl Fleet {
    async fn save(&self, table: &str, mut row: Value) -> Fallible<String> {
        let columns = row.as_object_mut().ok_or("row")?;
        columns
            .entry("projectId")
            .or_insert_with(|| json!(self.project_id));
        columns
            .entry("slug")
            .or_insert_with(|| json!(format!("row-{}", Uuid::new_v4().simple())));
        let table = find_table(table).ok_or("table")?;
        let saved = self
            .service
            .create(
                table,
                columns.clone(),
                &InteractionProps::root(),
                Vec::new(),
            )
            .await?;
        Ok(saved.record["_id"].as_str().ok_or("_id")?.to_string())
    }

    /// The same with a server that keeps things in `cache`.
    pub(super) fn with_cache(self, cache: Arc<dyn CacheBackend>) -> Self {
        let stores = ProbeHeartbeatStores {
            cache: Some(cache),
            ..ProbeHeartbeatStores::default()
        };
        let state = self.state.with_heartbeat_stores(stores);
        Self {
            router: probe_ingest::router(state.clone()),
            state,
            ..self
        }
    }

    /// A device of the probe, with the columns given beside its address.
    pub(super) async fn device(&self, hostname: &str, columns: Value) -> Fallible<String> {
        let mut row = json!({
            "name": hostname,
            "hostname": hostname,
            "probeId": self.probe_id,
        });
        if let (Some(row), Value::Object(columns)) = (row.as_object_mut(), columns) {
            row.extend(columns);
        }
        self.save("NetworkDevice", row).await
    }

    /// What the server answers a probe that asks for its users.
    async fn answer(&self) -> Fallible<Value> {
        let (status, answer) = post_json(
            &self.router,
            "/probe/snmp-trap/receiver",
            json!({
                "probeId": self.probe_id,
                "probeKey": self.probe_key,
                "snmpTrapReceiver": { "isEnabled": true, "port": 162, "refusals": [] },
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK);
        Ok(answer)
    }

    /// The users the Node probe takes from the answer, by name.
    async fn users(&self) -> Fallible<Vec<Value>> {
        let answer = self.answer().await?;
        let mut users: Vec<Value> = answer["users"]
            .as_array()
            .ok_or("users")?
            .iter()
            .filter_map(as_the_node_probe_reads_it)
            .collect();
        users.sort_by_key(|user| user["userName"].to_string());
        Ok(users)
    }
}

pub(super) async fn fleet() -> Fallible<Option<(ou_testkit::TestPgDatabase, Fleet)>> {
    let Some((db, pool, state, _jobs, router)) = setup_pg().await? else {
        return Ok(None);
    };
    let project_id = insert_project(&pool).await?;
    let probe_key = format!("pk-{}", Uuid::new_v4());
    let probe_id = insert_probe(&pool, Some(project_id), &probe_key, false).await?;
    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            encryption_secret: test_secret(),
            ..PgServiceConfig::default()
        },
    );
    let fleet = Fleet {
        pool,
        state,
        router,
        service,
        project_id,
        probe_id,
        probe_key,
    };
    Ok(Some((db, fleet)))
}

/// A device polled over SNMPv3 is one whose traps are taken, whichever columns hold its login:
/// those of today, or the one object the older releases wrote.
#[tokio::test]
async fn a_login_is_given_under_the_names_every_probe_reads() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    let today = fleet
        .device(
            "10.1.0.1",
            json!({
                "otherAddresses": "10.1.0.2, 2001:DB8::0001",
                "snmpVersion": "V3",
                "snmpV3SecurityLevel": "authPriv",
                "snmpV3Username": "core",
                "snmpV3AuthProtocol": "sha256",
                "snmpV3AuthKey": "core-auth-key",
                "snmpV3PrivProtocol": "aes128",
                "snmpV3PrivKey": "core-priv-key",
                "snmpEngineId": "80001F8804",
            }),
        )
        .await?;
    let older = fleet
        .device(
            "10.1.0.9",
            json!({
                "snmpVersion": "V3",
                "snmpV3Auth": {
                    "username": "edge",
                    "securityLevel": "authPriv",
                    "authProtocol": "SHA",
                    "authKey": "edge-auth-key",
                    "privProtocol": "DES",
                    "privKey": "edge-priv-key",
                },
            }),
        )
        .await?;

    let held_by = |device: &str| json!({ "projectIds": [fleet.project_id], "deviceIds": [device], "siteIds": [] });
    assert_eq!(
        json!(fleet.users().await?),
        json!([
            {
                "userName": "core",
                "securityLevel": "authPriv",
                "authProtocol": "SHA256",
                "authKey": "core-auth-key",
                "privProtocol": "AES",
                "privKey": "core-priv-key",
                "addresses": ["10.1.0.1", "10.1.0.2", "2001:db8::1"],
                "heldBy": held_by(&today),
            },
            {
                "userName": "edge",
                "securityLevel": "authPriv",
                "authProtocol": "SHA",
                "authKey": "edge-auth-key",
                "privProtocol": "DES",
                "privKey": "edge-priv-key",
                "addresses": ["10.1.0.9"],
                "heldBy": held_by(&older),
            },
        ])
    );

    // The probes of the first Rust release: their names, and no engine they would hold a trap to.
    for user in fleet.answer().await?["users"].as_array().ok_or("users")? {
        assert_eq!(user["username"], user["userName"]);
        assert_eq!(user["signedBy"], user["heldBy"]);
        assert_eq!(user.get("engineId"), None);
    }
    Ok(())
}

/// A device may send its traps with any login it has, not only the one it is polled with, and
/// many devices with one login are one user.
#[tokio::test]
async fn every_login_of_a_device_is_given_once_with_all_that_hold_it() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    let profile = |name: &str| {
        json!({
            "name": name,
            "snmpVersion": "V3",
            "snmpV3SecurityLevel": "authNoPriv",
            "snmpV3Username": name,
            "snmpV3AuthKey": format!("{name}-auth-key"),
        })
    };
    let profiles = "NetworkSnmpCredentialProfile";
    let of_site = fleet.save(profiles, profile("site")).await?;
    let of_device = fleet.save(profiles, profile("named")).await?;
    let campus = fleet
        .save(
            "NetworkSite",
            json!({
                "name": "Campus",
                "probeId": fleet.probe_id,
                "snmpCredentialProfileId": of_site,
            }),
        )
        .await?;
    let floor = fleet
        .save(
            "NetworkSite",
            json!({ "name": "Floor", "parentSiteId": campus }),
        )
        .await?;
    // Polled over v2c with its own community, and on a campus that has a login.
    let polled_over_v2c = fleet
        .device(
            "10.2.0.1",
            json!({ "snmpVersion": "V2c", "snmpCommunityString": "readers", "siteId": campus }),
        )
        .await?;
    let named = fleet
        .device(
            "10.2.0.2",
            json!({ "snmpCredentialProfileId": of_device, "siteId": campus }),
        )
        .await?;

    // A site's default is for its own devices, not for those of the sites below it.
    fleet.device("10.2.0.3", json!({ "siteId": floor })).await?;

    let mut on_campus = vec![polled_over_v2c, named.clone()];
    on_campus.sort();
    let mut addresses = fleet.users().await?[1]["addresses"].clone();
    if let Some(addresses) = addresses.as_array_mut() {
        addresses.sort_by_key(ToString::to_string);
    }
    assert_eq!(addresses, json!(["10.2.0.1", "10.2.0.2"]));
    let mut users = fleet.users().await?;
    for user in &mut users {
        user["addresses"] = Value::Null;
    }
    // An unset protocol is the poller's default.
    assert_eq!(
        json!(users),
        json!([
            {
                "userName": "named",
                "securityLevel": "authNoPriv",
                "authProtocol": "MD5",
                "authKey": "named-auth-key",
                "addresses": null,
                "heldBy": { "projectIds": [fleet.project_id], "deviceIds": [named], "siteIds": [] },
            },
            {
                "userName": "site",
                "securityLevel": "authNoPriv",
                "authProtocol": "MD5",
                "authKey": "site-auth-key",
                "addresses": null,
                "heldBy": {
                    "projectIds": [fleet.project_id],
                    "deviceIds": on_campus,
                    "siteIds": [campus],
                },
            },
        ])
    );
    Ok(())
}

/// What no poll could use is no user, and no login leaves the project it belongs to.
#[tokio::test]
async fn a_login_nothing_can_use_or_of_a_project_not_served_is_left_out() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    let login = |user_name: &str| {
        json!({
            "snmpVersion": "V3",
            "snmpV3SecurityLevel": "authNoPriv",
            "snmpV3Username": user_name,
            "snmpV3AuthProtocol": "SHA512",
            "snmpV3AuthKey": "an-auth-key",
        })
    };
    let with = |user_name: &str, column: &str, value: Value| {
        let mut columns = login(user_name);
        columns[column] = value;
        columns
    };
    fleet.device("10.3.0.1", login("good")).await?;
    let unusable = [
        with("unknown-level", "snmpV3SecurityLevel", json!("authAndPriv")),
        with("unknown-protocol", "snmpV3AuthProtocol", json!("SHA384")),
        with("no-key", "snmpV3AuthKey", Value::Null),
        with("no-privacy-key", "snmpV3SecurityLevel", json!("authPriv")),
        login("a-name-longer-than-thirty-two-letters"),
        with("not-v3-any-more", "snmpVersion", json!("V2c")),
    ];
    for (number, columns) in unusable.into_iter().enumerate() {
        fleet.device(&format!("10.3.1.{number}"), columns).await?;
    }
    // One whose row cannot be read keeps no other login from its probe.
    sqlx::query(
        r#"UPDATE "NetworkDevice" SET "snmpV3Auth" = '{"username": 1e400}'
           WHERE "hostname" = '10.3.1.0'"#,
    )
    .execute(&fleet.pool)
    .await?;
    // A device of another project that names this project's own probe: no API call saves one.
    let stranger = fleet.device("10.3.2.1", login("stranger")).await?;
    let other = insert_project(&fleet.pool).await?;
    sqlx::query(r#"UPDATE "NetworkDevice" SET "projectId" = $1 WHERE "_id"::text = $2"#)
        .bind(other)
        .bind(stranger)
        .execute(&fleet.pool)
        .await?;
    let names = |users: Vec<Value>| {
        let names: Vec<Value> = users
            .into_iter()
            .map(|user| user["userName"].clone())
            .collect();
        json!(names)
    };
    assert_eq!(names(fleet.users().await?), json!(["good"]));

    // On a global probe both projects are served, until one of them is no longer paid for.
    sqlx::query(r#"UPDATE "Probe" SET "isGlobalProbe" = true, "projectId" = NULL"#)
        .execute(&fleet.pool)
        .await?;
    assert_eq!(names(fleet.users().await?), json!(["good", "stranger"]));
    sqlx::query(
        r#"UPDATE "Project" SET "paymentProviderSubscriptionStatus" = 'canceled' WHERE "_id" = $1"#,
    )
    .bind(other)
    .execute(&fleet.pool)
    .await?;
    assert_eq!(names(fleet.users().await?), json!(["good"]));
    Ok(())
}

/// The probe is told of a hostname's addresses too, as a trap comes from one of those.
#[tokio::test]
async fn a_device_known_by_its_name_is_given_with_the_addresses_of_the_name() -> TestResult {
    let Some((_db, fleet)) = fleet().await? else {
        return Ok(());
    };
    fleet
        .device(
            "localhost",
            json!({ "snmpVersion": "V3", "snmpV3Username": "by-name" }),
        )
        .await?;
    let users = fleet.users().await?;
    assert_eq!(users[0]["securityLevel"], "noAuthNoPriv");
    let addresses = users[0]["addresses"].as_array().ok_or("addresses")?;
    assert!(
        addresses.contains(&json!("127.0.0.1")) || addresses.contains(&json!("::1")),
        "{addresses:?}"
    );
    Ok(())
}
