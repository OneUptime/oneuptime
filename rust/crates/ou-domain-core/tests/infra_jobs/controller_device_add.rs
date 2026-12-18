//! `NetworkControllerConnection:AddDevices` against a fake Meraki dashboard API: the devices
//! that are no device here are added as the person who asked, in sites named after their
//! Meraki networks, and what the ask did is written on the connection, as Node's
//! `NetworkControllerDeviceAddRunner` does.

use crate::support::{keyless, AnyError, TestResult};
use axum::extract::{Path, Query, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use chrono::Utc;
use ou_config::EnvSource;
use ou_db_pg::{PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_core::infra_jobs::controller_device_add::ADD_DEVICES;
use ou_domain_core::network_controller::meraki::MerakiEndpoint;
use ou_domain_core::network_controller_device_add::{
    ask, DeviceAddOutcome, DeviceAddRequest, DeviceAddRunner, DeviceAddState, DeviceAddStatus,
    PgPersonProps, DEVICE_ADD_NAME_TAKEN_REASON, DEVICE_ADD_UNDER_WAY,
    NOT_A_PROJECT_MEMBER_MESSAGE,
};
use ou_model_hooks::ModelHookDeps;
use ou_testkit::TestPgDatabase;
use ou_workers::catalog::{find_job_spec, DomainExecutorRegistry};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

const API_KEY: &str = "0123456789abcdef0123456789abcdef01234567";
const ORGANIZATION: &str = "549236";

/// The fake dashboard: what it serves, and the requests it was sent.
struct Meraki {
    origin: String,
    requests: Mutex<Vec<String>>,
}

fn device(serial: &str, name: &str, kind: &str, ip: &str, mac: &str, network: &str) -> Value {
    json!({
        "serial": serial, "name": name, "productType": kind, "lanIp": ip, "mac": mac,
        "networkId": network, "model": "MS120-8", "firmware": "switch-15-21",
        "address": format!("{network} street 1"),
    })
}

fn refused() -> Response {
    (
        StatusCode::UNAUTHORIZED,
        Json(json!({ "errors": ["Invalid API key"] })),
    )
        .into_response()
}

fn allowed(headers: &HeaderMap) -> bool {
    headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        == Some(format!("Bearer {API_KEY}").as_str())
}

async fn organization(
    State(meraki): State<Arc<Meraki>>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Response {
    meraki.requests.lock().push(format!("/organizations/{org}"));
    if !allowed(&headers) {
        return refused();
    }
    Json(json!({ "id": org, "name": "Acme Org" })).into_response()
}

async fn networks(
    State(meraki): State<Arc<Meraki>>,
    Path(org): Path<String>,
    headers: HeaderMap,
) -> Response {
    meraki
        .requests
        .lock()
        .push(format!("/organizations/{org}/networks"));
    if !allowed(&headers) {
        return refused();
    }
    Json(json!([
        { "id": "N1", "name": "HQ" },
        { "id": "N2", "name": "Branch" },
        { "id": "N3", "name": "Lab" },
    ]))
    .into_response()
}

/// The organization's devices, over two pages as Meraki's `Link` header pages them.
async fn devices(
    State(meraki): State<Arc<Meraki>>,
    Path(org): Path<String>,
    Query(query): Query<HashMap<String, String>>,
    headers: HeaderMap,
) -> Response {
    let page = query.get("startingAfter").cloned();
    meraki.requests.lock().push(format!(
        "/organizations/{org}/devices?{}",
        page.as_deref().unwrap_or("first")
    ));
    if !allowed(&headers) {
        return refused();
    }
    if page.is_none() {
        let next = format!(
            "<{}/api/v1/organizations/{org}/devices?perPage=1000&startingAfter=Q2AA-0004>; rel=\"next\"",
            meraki.origin
        );
        return (
            [(header::LINK, next)],
            Json(json!([
                // A device here already: matched by its serial number.
                device("Q2AA-0001", "hq-core", "switch", "10.0.0.1", "", "N1"),
                // Its name is taken here: it is added as "core-sw (Branch)", in a new site.
                device(
                    "Q2AA-0002",
                    "core-sw",
                    "switch",
                    "10.0.0.2",
                    "AA-BB-CC-00-00-02",
                    "N2"
                ),
                device("Q2AA-0003", "ap-1", "wireless", "10.0.0.3", "", "N1"),
                // No address to poll it at.
                device("Q2AA-0004", "sw-no-ip", "switch", "", "", "N1"),
            ])),
        )
            .into_response();
    }
    Json(json!([
        // A device here has its address.
        device("Q2AA-0005", "sw-taken", "switch", "10.0.0.5", "", "N1"),
        // An archived device here has its MAC.
        device(
            "Q2AA-0006",
            "sw-archived",
            "switch",
            "10.0.0.6",
            "aa:bb:cc:00:00:06",
            "N1"
        ),
        device("Q2AA-0007", "sensor-1", "sensor", "10.0.0.7", "", "N1"),
        // A kind not asked for.
        device("Q2AA-0008", "cam-1", "camera", "10.0.0.8", "", "N1"),
        // Every name it could have is taken: not added, and its new site goes again.
        device("Q2AA-0009", "dup", "switch", "10.0.0.9", "", "N3"),
    ]))
    .into_response()
}

async fn fake_meraki() -> Result<Arc<Meraki>, AnyError> {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let origin = format!("http://{}", listener.local_addr()?);
    let meraki = Arc::new(Meraki {
        origin,
        requests: Mutex::new(Vec::new()),
    });
    let app = Router::new()
        .route("/api/v1/organizations/{org}", get(organization))
        .route("/api/v1/organizations/{org}/networks", get(networks))
        .route("/api/v1/organizations/{org}/devices", get(devices))
        .with_state(meraki.clone());
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    Ok(meraki)
}

/// The records' service with the hooks the server's has.
fn service(pool: &PgPool) -> Result<PgService, AnyError> {
    let mut hooks = PgHookRegistry::new();
    ou_model_hooks::register_model_hooks(&mut hooks, &ModelHookDeps::new())?;
    ou_domain_core::network_parity::register_network_hooks(&mut hooks)?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

struct Fleet {
    project: Uuid,
    user: Uuid,
    connection: Uuid,
    probe: Uuid,
    switch_role: Uuid,
    access_point_role: Uuid,
    hq: Uuid,
}

async fn insert_device(
    conn: &mut PgConnection,
    project: Uuid,
    name: &str,
    hostname: &str,
    serial: Option<&str>,
    mac: Option<&str>,
    archived: bool,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("projectId", "name", "slug", "hostname", "serialNumber",
             "macAddress", "isArchived", "version")
           VALUES ($1, $2, $2 || '-' || gen_random_uuid(), $3, $4, $5, $6, 1)"#,
    )
    .bind(project)
    .bind(name)
    .bind(hostname)
    .bind(serial)
    .bind(mac)
    .bind(archived)
    .execute(conn)
    .await?;
    Ok(())
}

/// A project whose owner asked to add the switches and access points of its Meraki
/// organization, into sites, polled by the project's probe.
async fn fleet(db: &TestPgDatabase, member: bool) -> Result<Fleet, AnyError> {
    let mut conn = keyless(db).await?;
    let project: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Project" ("name", "slug", "version") VALUES ('Retail', 'retail-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let user: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "User" ("email", "name", "slug", "version")
           VALUES ('owner-' || gen_random_uuid() || '@example.com', 'Owner', 'owner-' || gen_random_uuid(), 1)
           RETURNING "_id""#,
    )
    .fetch_one(&mut conn)
    .await?;
    let team: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Team" ("version", "projectId", "name", "slug") VALUES (1, $1, 'Owners', 'owners-' || gen_random_uuid())
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    if member {
        sqlx::query(
            r#"INSERT INTO "TeamMember" ("version", "projectId", "teamId", "userId", "hasAcceptedInvitation")
               VALUES (1, $1, $2, $3, true)"#,
        )
        .bind(project)
        .bind(team)
        .bind(user)
        .execute(&mut conn)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "TeamPermission" ("version", "projectId", "teamId", "permission", "isBlockPermission")
           VALUES (1, $1, $2, 'ProjectOwner', false)"#,
    )
    .bind(project)
    .bind(team)
    .execute(&mut conn)
    .await?;
    let probe: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "Probe" ("version", "projectId", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES (1, $1, 'key-' || gen_random_uuid(), 'Store probe', 'probe-' || gen_random_uuid(), '1.0.0', false)
           RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    let role = |key: &'static str| {
        sqlx::query_scalar::<_, Uuid>(
            r#"INSERT INTO "NetworkDeviceRole" ("version", "projectId", "name", "slug", "key")
               VALUES (1, $1, $2, $2 || '-' || gen_random_uuid(), $2) RETURNING "_id""#,
        )
        .bind(project)
        .bind(key)
    };
    let switch_role = role("switch").fetch_one(&mut conn).await?;
    let access_point_role = role("wirelessAccessPoint").fetch_one(&mut conn).await?;
    let hq: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkSite" ("version", "projectId", "name", "slug", "nextRollupDueAt")
           VALUES (1, $1, 'HQ', 'hq-' || gen_random_uuid(), now()) RETURNING "_id""#,
    )
    .bind(project)
    .fetch_one(&mut conn)
    .await?;
    insert_device(
        &mut conn,
        project,
        "hq-core-old",
        "10.9.0.1",
        Some("q2aa-0001"),
        None,
        false,
    )
    .await?;
    insert_device(&mut conn, project, "core-sw", "10.9.0.2", None, None, false).await?;
    insert_device(&mut conn, project, "holder", "10.0.0.5", None, None, false).await?;
    insert_device(
        &mut conn,
        project,
        "old-sw",
        "10.9.0.6",
        None,
        Some("aa:bb:cc:00:00:06"),
        true,
    )
    .await?;
    for (name, hostname) in [
        ("dup", "10.9.1.1"),
        ("dup (Lab)", "10.9.1.2"),
        ("dup (Q2AA-0009)", "10.9.1.3"),
    ] {
        insert_device(&mut conn, project, name, hostname, None, None, false).await?;
    }
    let request = DeviceAddRequest {
        product_types: vec!["switch".to_string(), "wireless".to_string()],
        group_by_site: true,
        probe_id: Some(probe.to_string()),
    };
    let queued = DeviceAddState::queued(request, &user.to_string(), Utc::now());
    let connection: Uuid = sqlx::query_scalar(
        r#"INSERT INTO "NetworkControllerConnection" ("projectId", "name", "provider", "config", "secrets",
             "isEnabled", "lastDeviceAdd", "version")
           VALUES ($1, 'Acme Meraki', 'meraki', $2, $3, true, $4, 1) RETURNING "_id""#,
    )
    .bind(project)
    .bind(json!({ "region": "global", "organizationId": ORGANIZATION }))
    .bind(json!({ "apiKey": API_KEY }).to_string())
    .bind(queued.to_json())
    .fetch_one(&mut conn)
    .await?;
    Ok(Fleet {
        project,
        user,
        connection,
        probe,
        switch_role,
        access_point_role,
        hq,
    })
}

async fn run(
    pool: &PgPool,
    service: &PgService,
    meraki: &Meraki,
    connection: Uuid,
) -> Result<DeviceAddState, AnyError> {
    let env = EnvSource::default();
    let person = PgPersonProps::new(pool.clone(), &env, false);
    let runner = DeviceAddRunner {
        service,
        pool,
        env: &env,
        person: &person,
        meraki: Some(MerakiEndpoint::fixed(&meraki.origin)),
    };
    match runner.run(connection).await? {
        DeviceAddOutcome::Ended(state) => Ok(*state),
        DeviceAddOutcome::Skipped => Err("the queued ask was run".into()),
    }
}

async fn read_jobs(pool: &PgPool, connection: Uuid) -> Result<Vec<String>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT "payload"->>'jobName' FROM "ou_jobs" WHERE "payload"->'data'->>'connectionId' = $1
           ORDER BY "id""#,
    )
    .bind(connection.to_string())
    .fetch_all(pool)
    .await
}

#[tokio::test]
async fn the_job_is_node_s() -> TestResult {
    let pool = sqlx::postgres::PgPoolOptions::new().connect_lazy("postgres://localhost/unused")?;
    let mut registry = DomainExecutorRegistry::ported_only();
    ou_domain_core::register_executors(&mut registry, &crate::support::deps(&pool));
    let spec = find_job_spec(ADD_DEVICES, false).ok_or("the catalog has the job")?;
    assert!(registry.runs(spec));
    Ok(())
}

#[tokio::test]
async fn the_devices_that_are_no_device_here_are_added_as_the_person_into_their_sites() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let meraki = fake_meraki().await?;
    let fleet = fleet(&db, true).await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let service = service(&pool)?;
    let state = run(&pool, &service, &meraki, fleet.connection).await?;

    assert_eq!(state.status, DeviceAddStatus::Done, "{:?}", state.message);
    assert_eq!(
        (state.to_add_count, state.added_count, state.failed_count),
        (3, 2, 1)
    );
    assert_eq!(
        (
            state.without_address_count,
            state.taken_count,
            state.archived_count,
            state.remaining_count
        ),
        (1, 1, 1, 0)
    );
    // "Branch" was added; "Lab", added for a device that could not be, went again.
    assert_eq!(state.created_site_count, 1);
    assert_eq!(state.failure_reasons.len(), 1);
    assert_eq!(
        state.failure_reasons[0].reason,
        DEVICE_ADD_NAME_TAKEN_REASON
    );
    assert_eq!(state.failure_reasons[0].names, vec!["dup (Q2AA-0009)"]);
    assert!(state.finished_at.is_some());

    // Both pages of the device list were read with the connection's key.
    let requests = meraki.requests.lock().clone();
    assert!(
        requests.contains(&format!("/organizations/{ORGANIZATION}/devices?Q2AA-0004")),
        "{requests:?}"
    );

    let branch: (Uuid, Option<String>) = sqlx::query_as(
        r#"SELECT "_id", "address" FROM "NetworkSite"
           WHERE "projectId" = $1 AND "name" = 'Branch' AND "deletedAt" IS NULL"#,
    )
    .bind(fleet.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(branch.1.as_deref(), Some("N2 street 1"));
    let lab_left: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "NetworkSite" WHERE "projectId" = $1 AND "name" = 'Lab' AND "deletedAt" IS NULL"#,
    )
    .bind(fleet.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(lab_left, 0);

    let added = sqlx::query(
        r#"SELECT "name", "hostname", "siteId", "networkDeviceRoleId", "probeId", "serialNumber",
             "macAddress", "discoveredDetails", "createdByUserId"
           FROM "NetworkDevice" WHERE "projectId" = $1 AND "serialNumber" IN ('Q2AA-0002', 'Q2AA-0003')
           ORDER BY "serialNumber""#,
    )
    .bind(fleet.project)
    .fetch_all(&pool)
    .await?;
    assert_eq!(added.len(), 2);
    let core: &sqlx::postgres::PgRow = &added[0];
    assert_eq!(core.try_get::<String, _>("name")?, "core-sw (Branch)");
    assert_eq!(core.try_get::<String, _>("hostname")?, "10.0.0.2");
    assert_eq!(core.try_get::<Option<Uuid>, _>("siteId")?, Some(branch.0));
    assert_eq!(
        core.try_get::<Option<Uuid>, _>("networkDeviceRoleId")?,
        Some(fleet.switch_role)
    );
    assert_eq!(
        core.try_get::<Option<Uuid>, _>("probeId")?,
        Some(fleet.probe)
    );
    assert_eq!(
        core.try_get::<Option<String>, _>("macAddress")?.as_deref(),
        Some("aa:bb:cc:00:00:02")
    );
    assert_eq!(
        core.try_get::<Option<Uuid>, _>("createdByUserId")?,
        Some(fleet.user),
        "made as the person who asked"
    );
    let details: Value = core.try_get("discoveredDetails")?;
    assert_eq!(
        details["controller"]["readBy"],
        json!({ "type": "networkController", "id": fleet.connection.to_string(), "name": "Acme Meraki" })
    );
    assert_eq!(details["controller"]["values"]["networkName"], "Branch");
    assert_eq!(details["controller"]["values"]["serialNumber"], "Q2AA-0002");
    let ap = &added[1];
    assert_eq!(ap.try_get::<String, _>("name")?, "ap-1");
    assert_eq!(ap.try_get::<Option<Uuid>, _>("siteId")?, Some(fleet.hq));
    assert_eq!(
        ap.try_get::<Option<Uuid>, _>("networkDeviceRoleId")?,
        Some(fleet.access_point_role)
    );
    // Nothing else of the organization's was added.
    let others: i64 = sqlx::query_scalar(
        r#"SELECT count(*) FROM "NetworkDevice" WHERE "projectId" = $1 AND "serialNumber" LIKE 'Q2AA-%'
             AND "serialNumber" NOT IN ('Q2AA-0002', 'Q2AA-0003')"#,
    )
    .bind(fleet.project)
    .fetch_one(&pool)
    .await?;
    assert_eq!(others, 0);

    // What it did is on the connection, and a read of the connection is queued.
    let stored: Value = sqlx::query_scalar(
        r#"SELECT "lastDeviceAdd" FROM "NetworkControllerConnection" WHERE "_id" = $1"#,
    )
    .bind(fleet.connection)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        DeviceAddState::read(Some(&stored)).map(|stored| stored.to_json()),
        Some(state.to_json())
    );
    assert_eq!(
        read_jobs(&pool, fleet.connection).await?,
        vec!["NetworkControllerConnection:Read"]
    );

    // The ask is done: the job run again adds nothing more.
    let env = EnvSource::default();
    let person = PgPersonProps::new(pool.clone(), &env, false);
    let again = DeviceAddRunner {
        service: &service,
        pool: &pool,
        env: &env,
        person: &person,
        meraki: Some(MerakiEndpoint::fixed(&meraki.origin)),
    }
    .run(fleet.connection)
    .await?;
    assert_eq!(again, DeviceAddOutcome::Skipped);
    Ok(())
}

#[tokio::test]
async fn an_ask_of_a_person_no_longer_a_member_or_a_key_meraki_refuses_adds_nothing() -> TestResult
{
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let meraki = fake_meraki().await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    let service = service(&pool)?;

    let gone = fleet(&db, false).await?;
    let state = run(&pool, &service, &meraki, gone.connection).await?;
    assert_eq!(state.status, DeviceAddStatus::Failed);
    assert_eq!(state.message.as_deref(), Some(NOT_A_PROJECT_MEMBER_MESSAGE));
    assert!(meraki.requests.lock().is_empty(), "Meraki was not asked");

    let refused = fleet(&db, true).await?;
    sqlx::query(r#"UPDATE "NetworkControllerConnection" SET "secrets" = $2 WHERE "_id" = $1"#)
        .bind(refused.connection)
        .bind(json!({ "apiKey": "ffffffffffffffffffffffffffffffffffffffff" }).to_string())
        .execute(&pool)
        .await?;
    let state = run(&pool, &service, &meraki, refused.connection).await?;
    assert_eq!(state.status, DeviceAddStatus::Failed);
    assert_eq!(
        state.message.as_deref(),
        Some("Meraki answered the organization with HTTP 401: Invalid API key")
    );
    for project in [gone.project, refused.project] {
        let added: i64 = sqlx::query_scalar(
            r#"SELECT count(*) FROM "NetworkDevice" WHERE "projectId" = $1 AND "serialNumber" LIKE 'Q2AA-%'
                 AND "serialNumber" <> 'q2aa-0001'"#,
        )
        .bind(project)
        .fetch_one(&pool)
        .await?;
        assert_eq!(added, 0);
    }
    assert!(read_jobs(&pool, refused.connection).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn an_ask_is_recorded_and_queued_and_one_under_way_is_not_asked_again() -> TestResult {
    let (db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let fleet = fleet(&db, true).await?;
    ou_jobs::PgJobQueue::new(pool.clone())
        .ensure_schema()
        .await?;
    // The fleet's ask is done.
    sqlx::query(
        r#"UPDATE "NetworkControllerConnection" SET "lastDeviceAdd" = jsonb_set("lastDeviceAdd", '{status}', '"done"')
           WHERE "_id" = $1"#,
    )
    .bind(fleet.connection)
    .execute(&pool)
    .await?;
    let request = DeviceAddRequest {
        product_types: vec!["switch".to_string()],
        group_by_site: false,
        probe_id: None,
    };
    let now = Utc::now();
    let state = ask(
        &pool,
        fleet.project,
        fleet.connection,
        &fleet.user.to_string(),
        request.clone(),
        now,
    )
    .await?
    .map_err(|refusal| refusal.message().to_string())?;
    assert_eq!(state.status, DeviceAddStatus::Queued);
    let stored: Value = sqlx::query_scalar(
        r#"SELECT "lastDeviceAdd" FROM "NetworkControllerConnection" WHERE "_id" = $1"#,
    )
    .bind(fleet.connection)
    .fetch_one(&pool)
    .await?;
    assert_eq!(
        DeviceAddState::read(Some(&stored)).map(|stored| stored.to_json()),
        Some(state.to_json())
    );
    assert_eq!(read_jobs(&pool, fleet.connection).await?, vec![ADD_DEVICES]);
    let again = ask(
        &pool,
        fleet.project,
        fleet.connection,
        &fleet.user.to_string(),
        request,
        now,
    )
    .await?;
    assert_eq!(
        again.err().map(|refusal| refusal.message().to_string()),
        Some(DEVICE_ADD_UNDER_WAY.to_string())
    );
    assert_eq!(read_jobs(&pool, fleet.connection).await?, vec![ADD_DEVICES]);
    Ok(())
}
