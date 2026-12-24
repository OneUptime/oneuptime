//! The probe API served from Node's probe tables on PostgreSQL: registration,
//! the key check and heartbeat, the monitor and monitor-test claims and the
//! pending count, each answered as Node answers it.

use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{HeaderMap, Method, Request, StatusCode};
use axum::Router;
use chrono::Utc;
use http_body_util::BodyExt;
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgService, PgServiceConfig, SqlxPgExecutor};
use ou_ingest::auth::MemoryJobEnqueuer;
use ou_ingest::probe_ingest::{
    self, ProbeIngestState, ProbeSchedulingLane, ProbeSchedulingLimiter,
    INVALID_REGISTER_PROBE_KEY_MESSAGE, MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
    PROBE_NOT_LOOKED_UP_MESSAGE, REGISTRATION_DISABLED_MESSAGE, SHIPPED_PROBE_KEY_MESSAGE,
    WRONG_PROBE_ID_OR_KEY_MESSAGE, WRONG_PROBE_KEYS_MESSAGE, WRONG_PROBE_REGISTRATION_KEYS_MESSAGE,
};
use ou_monitor::probe_store::PgProbeStore;
use ou_probe::client::ProbeApiClient;
use ou_probe::config::ProbeConfig;
use ou_probe::wire::ProbeMonitorResponse;
use ou_testkit::TestPgDatabase;
use ou_workers::execution::JobDeadline;
use ou_workers::executors::probe_major_release::notify_probes_major_release_behind;
use ou_workers::ExecutorDeps;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::error::Error;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn Error>>;

const NODE_ANSWERS: &str =
    include_str!("../../../ou-monitor/tests/fixtures/node_claimed_monitors.json");
const UNEXPLAINED: &str =
    "The server ran into a problem it could not explain, so this did not finish. Try again in a moment.";

fn secret() -> String {
    concat!("probe-api-", "test-", "encryption").to_string()
}

fn register_key() -> String {
    concat!("register-", "key-", "long-random").to_string()
}

struct Api {
    _db: TestPgDatabase,
    pool: PgPool,
    state: ProbeIngestState,
    jobs: Arc<MemoryJobEnqueuer>,
    router: Router,
}

async fn api() -> Result<Option<Api>, Box<dyn Error>> {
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
    let (state, jobs, _) = ProbeIngestState::in_memory();
    let state = state.with_probe_store(store);
    state.set_register_probe_key(Some(register_key()));
    let router = probe_ingest::router(state.clone());
    Ok(Some(Api {
        _db: db,
        pool,
        state,
        jobs,
        router,
    }))
}

async fn post(
    router: &Router,
    uri: &str,
    body: Value,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error>> {
    post_from(router, [203, 0, 113, 9], uri, body).await
}

/// [`post`], from the client at `address`.
async fn post_from(
    router: &Router,
    address: [u8; 4],
    uri: &str,
    body: Value,
) -> Result<(StatusCode, HeaderMap, Value), Box<dyn Error>> {
    let request = Request::builder()
        .method(Method::POST)
        .uri(uri)
        .header("content-type", "application/json")
        .extension(ConnectInfo(SocketAddr::from((address, 40_000))))
        .body(Body::from(body.to_string()))?;
    let response = router.clone().oneshot(request).await?;
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = response.into_body().collect().await?.to_bytes();
    let body = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes)?
    };
    Ok((status, headers, body))
}

/// Waits, a bounded while, for `check` to hold.
async fn eventually<F, Fut>(mut check: F) -> Result<bool, Box<dyn Error>>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<bool, Box<dyn Error>>>,
{
    for _ in 0..100 {
        if check().await? {
            return Ok(true);
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    Ok(false)
}

async fn probe(pool: &PgPool, key: &str) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "key", "name", "slug", "probeVersion", "isGlobalProbe")
           VALUES ($1, 1, $2, 'Probe', $3, '1.0.0', true)"#,
    )
    .bind(id)
    .bind(ou_crypto::encrypt(key, &secret()))
    .bind(format!("probe-{id}"))
    .execute(pool)
    .await?;
    Ok(id)
}

/// A project, its status and a monitor of Node's fixture due to `probe_id`.
async fn due_monitor(pool: &PgPool, probe_id: Uuid, case: &Value) -> Result<Uuid, Box<dyn Error>> {
    let project_id = Uuid::parse_str(case["row"]["monitorProjectId"].as_str().unwrap_or_default())?;
    let monitor_id = Uuid::parse_str(case["row"]["monitorId"].as_str().unwrap_or_default())?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)
           ON CONFLICT ("_id") DO NOTHING"#,
    )
    .bind(project_id)
    .bind(format!("p-{project_id}"))
    .execute(pool)
    .await?;
    let status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', $3, '#00ff00', 1)"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("s-{status_id}"))
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
             "currentMonitorStatusId", "monitorSteps", "monitoringInterval")
           VALUES ($1, 1, $2, 'M', $3, $4, $5, $6, $7)"#,
    )
    .bind(monitor_id)
    .bind(project_id)
    .bind(format!("m-{monitor_id}"))
    .bind(case["row"]["monitorType"].as_str())
    .bind(status_id)
    .bind(&case["row"]["monitorSteps"])
    .bind(case["row"]["monitoringInterval"].as_str())
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
           VALUES (1, $1, $2, $3, now() - interval '1 minute')"#,
    )
    .bind(project_id)
    .bind(probe_id)
    .bind(monitor_id)
    .execute(pool)
    .await?;
    Ok(project_id)
}

/// #17364: a probe sends its key in the headers and names its release in the body. The release is
/// kept from its first request on, whichever that is, also over the one kept before the probe
/// was updated, and its owners are not told that it is behind.
#[tokio::test]
async fn the_release_a_probe_runs_is_kept_from_its_first_request() -> TestResult {
    const RELEASE: &str = "18.8.0";
    let Some(api) = api().await? else {
        return Ok(());
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let url = format!("http://{}", listener.local_addr()?);
    let app = api.router.clone();
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    tokio::spawn(std::future::IntoFuture::into_future(axum::serve(
        listener, app,
    )));

    let project = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(project)
    .bind(format!("p-{project}"))
    .execute(&api.pool)
    .await?;
    let monitor = Uuid::new_v4().to_string();
    for (request, kept_before) in [
        ("alive", Some("17.9.0")),
        ("monitor/list", None),
        ("a check's result", None),
    ] {
        let key = Uuid::new_v4().to_string();
        let id = probe(&api.pool, &key).await?;
        sqlx::query(
            r#"UPDATE "Probe"
               SET "projectId" = $2, "isGlobalProbe" = FALSE, "connectionStatus" = 'connected',
                   "lastAlive" = NOW(), "reportedVersion" = $3
               WHERE "_id" = $1"#,
        )
        .bind(id)
        .bind(project)
        .bind(kept_before)
        .execute(&api.pool)
        .await?;
        let client = ProbeApiClient::new(&ProbeConfig::from_env(
            &EnvSource::from_pairs([
                ("ONEUPTIME_URL", url.as_str()),
                ("PROBE_ID", &id.to_string()),
                ("PROBE_KEY", &key),
                ("APP_VERSION", RELEASE),
            ]),
            None,
        )?)?;
        match request {
            "alive" => drop(client.register_or_validate().await?),
            "monitor/list" => drop(client.fetch_monitor_list(10, None).await?),
            _ => {
                let result = ProbeMonitorResponse::new(project, &monitor, &monitor, id);
                client.ingest_response_batch(&[result]).await?;
            }
        }
        let is_kept = eventually(|| async {
            let version: Option<String> =
                sqlx::query_scalar(r#"SELECT "reportedVersion" FROM "Probe" WHERE "_id" = $1"#)
                    .bind(id)
                    .fetch_one(&api.pool)
                    .await?;
            Ok(version.as_deref() == Some(RELEASE))
        });
        assert!(is_kept.await?, "after its first request, {request}");
    }

    let service = PgService::new(
        Arc::new(SqlxPgExecutor::new(api.pool.clone(), None)),
        PgServiceConfig::default(),
    );
    let cache = Arc::new(LocalCacheBackend::new(1_000));
    let deps = ExecutorDeps::new(api.pool.clone(), Arc::new(service), cache);
    let deadline = JobDeadline::none();
    let run = notify_probes_major_release_behind(&deps, RELEASE, Utc::now(), &deadline).await?;
    assert_eq!((run.read, run.told), (3, 0), "{run:?}");
    Ok(())
}

fn node_case(name: &str) -> Result<Value, Box<dyn Error>> {
    let cases: Vec<Value> = serde_json::from_str(NODE_ANSWERS)?;
    cases
        .into_iter()
        .find(|case| case["name"] == name)
        .ok_or_else(|| format!("no Node answer named {name}").into())
}

#[tokio::test]
async fn registers_global_probes_in_nodes_table_and_lets_them_in() -> TestResult {
    let Some(api) = api().await? else {
        return Ok(());
    };
    let probe_key = Uuid::new_v4().to_string();
    let registration = json!({
        "registerProbeKey": register_key(),
        "probeKey": probe_key,
        "probeName": "Frankfurt",
        "probeDescription": "Europe",
    });
    let (status, _, made) = post(&api.router, "/register", registration.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(made["message"], "Probe registered successfully");
    let id = made["_id"].as_str().ok_or("an id")?.to_string();
    let (status, _, again) = post(&api.router, "/probe-ingest/register", registration).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        again,
        json!({"_id": id, "message": "Probe already registered"})
    );

    // In, with its heartbeat written: the version it reports and where it wrote from.
    let (status, _, alive) = post(
        &api.router,
        "/alive",
        json!({"probeId": id, "probeKey": probe_key, "probeVersion": "v2.0.0"}),
    )
    .await?;
    assert_eq!((status, alive), (StatusCode::OK, json!({})));
    assert!(api.state.is_last_alive_throttled(&id));
    let probe_id = Uuid::parse_str(&id)?;
    let pool = api.pool.clone();
    let written = eventually(|| {
        let pool = pool.clone();
        async move {
            let row = sqlx::query(
                r#"SELECT "reportedVersion", "egressIpAddress" FROM "Probe" WHERE "_id" = $1"#,
            )
            .bind(probe_id)
            .fetch_one(&pool)
            .await?;
            Ok(row
                .try_get::<Option<String>, _>("reportedVersion")?
                .as_deref()
                == Some("2.0.0")
                && row
                    .try_get::<Option<String>, _>("egressIpAddress")?
                    .as_deref()
                    == Some("203.0.113.9"))
        }
    })
    .await?;
    assert!(written, "the heartbeat is written");

    // Wrong keys for an id no probe has are never counted: nothing can be let in with it.
    let nobody = Uuid::new_v4().to_string();
    for attempt in 0..15 {
        let (status, _, refused) = post(
            &api.router,
            "/alive",
            json!({"probeId": nobody, "probeKey": format!("a-guess-{attempt}")}),
        )
        .await?;
        assert_eq!(
            (status, &refused["message"]),
            (
                StatusCode::BAD_REQUEST,
                &json!(WRONG_PROBE_ID_OR_KEY_MESSAGE)
            )
        );
    }
    // Ten different wrong keys for the probe are refused in Node's words...
    for attempt in 0..10 {
        let (status, _, refused) = post(
            &api.router,
            "/alive",
            json!({"probeId": id, "probeKey": format!("a-wrong-key-{attempt}")}),
        )
        .await?;
        assert_eq!(
            (status, &refused["message"]),
            (
                StatusCode::BAD_REQUEST,
                &json!(WRONG_PROBE_ID_OR_KEY_MESSAGE)
            ),
            "wrong key {attempt}"
        );
    }
    // ...the eleventh is refused for a while, and so is the probe's right key from that
    // address, in any spelling of its id; from another address the probe goes on.
    let (status, headers, over) = post(
        &api.router,
        "/alive",
        json!({"probeId": id, "probeKey": "a-wrong-key-10"}),
    )
    .await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(over["message"], WRONG_PROBE_KEYS_MESSAGE);
    assert!(headers.contains_key("retry-after"));
    let (status, _, over) = post(
        &api.router,
        "/alive",
        json!({"probeId": id.to_uppercase(), "probeKey": probe_key}),
    )
    .await?;
    assert_eq!(
        (status, &over["message"]),
        (
            StatusCode::TOO_MANY_REQUESTS,
            &json!(WRONG_PROBE_KEYS_MESSAGE)
        )
    );
    let (status, _, alive) = post_from(
        &api.router,
        [198, 51, 100, 30],
        "/alive",
        json!({"probeId": id, "probeKey": probe_key}),
    )
    .await?;
    assert_eq!((status, alive), (StatusCode::OK, json!({})));

    // Node's refusals of a registration, in Node's words.
    let refusals = [
        (
            json!({"registerProbeKey": register_key()}),
            MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
        ),
        (
            json!({"registerProbeKey": register_key(), "probeKey": ""}),
            MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
        ),
        (
            json!({"registerProbeKey": register_key(), "probeKey": 0}),
            MISSING_REGISTRATION_PROBE_KEY_MESSAGE,
        ),
        (
            json!({"registerProbeKey": register_key(), "probeKey": 5}),
            SHIPPED_PROBE_KEY_MESSAGE,
        ),
        (
            json!({"registerProbeKey": register_key(), "probeKey": "   "}),
            SHIPPED_PROBE_KEY_MESSAGE,
        ),
        (
            json!({"registerProbeKey": "", "probeKey": "k"}),
            INVALID_REGISTER_PROBE_KEY_MESSAGE,
        ),
    ];
    for (body, message) in refusals {
        let (status, _, answer) = post(&api.router, "/register", body.clone()).await?;
        assert_eq!(
            (status, &answer["message"]),
            (StatusCode::BAD_REQUEST, &json!(message)),
            "{body}"
        );
    }
    // A new probe needs a name: refused as Node's create refuses it, through its error handler.
    let (status, _, nameless) = post(
        &api.router,
        "/register",
        json!({"registerProbeKey": register_key(), "probeKey": Uuid::new_v4().to_string()}),
    )
    .await?;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        nameless,
        json!({"error": "name is required. Fill in name, then try again."})
    );

    // Ten different wrong registration keys are refused as wrong keys; the eleventh is
    // refused for a while, and so is the right key from that address.
    for attempt in 0..10 {
        let (status, _, body) = post(
            &api.router,
            "/register",
            json!({"registerProbeKey": format!("wrong-{attempt}"), "probeKey": "k"}),
        )
        .await?;
        assert_eq!(
            (status, &body["message"]),
            (
                StatusCode::BAD_REQUEST,
                &json!(INVALID_REGISTER_PROBE_KEY_MESSAGE)
            ),
            "wrong registration key {attempt}"
        );
    }
    for key in ["wrong-10".to_string(), register_key()] {
        let (status, headers, body) = post(
            &api.router,
            "/register",
            json!({"registerProbeKey": key, "probeKey": "k"}),
        )
        .await?;
        assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(body["message"], WRONG_PROBE_REGISTRATION_KEYS_MESSAGE);
        assert!(headers.contains_key("retry-after"));
    }

    api.state.set_register_probe_key(None);
    let (status, _, off) = post(&api.router, "/register", json!({})).await?;
    assert_eq!(
        (status, &off["message"]),
        (
            StatusCode::BAD_REQUEST,
            &json!(REGISTRATION_DISABLED_MESSAGE)
        )
    );
    Ok(())
}

#[tokio::test]
async fn hands_a_probe_its_due_monitors_as_node_does() -> TestResult {
    let Some(api) = api().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let probe_id = probe(&api.pool, &key).await?;
    let website = node_case("website-default")?;
    due_monitor(&api.pool, probe_id, &website).await?;
    let credentials = json!({"probeId": probe_id.to_string(), "probeKey": key});
    let with = |extra: Value| {
        let mut body = credentials.clone();
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    };

    let (status, _, pending) =
        post(&api.router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!((status, pending), (StatusCode::OK, json!({"count": 1})));

    let (status, headers, listed) = post(
        &api.router,
        "/monitor/list",
        with(json!({"limit": 10, "syntheticLimit": 2})),
    )
    .await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed,
        json!({"data": [website["probeAnswer"]], "count": 1, "skip": 0, "limit": 10})
    );
    assert_eq!(
        headers
            .get("x-oneuptime-synthetic-limit-applied")
            .and_then(|value| value.to_str().ok()),
        Some("2")
    );
    let due_in_ms: i64 = headers
        .get("x-oneuptime-monitors-due-in-ms")
        .and_then(|value| value.to_str().ok())
        .ok_or("when the next monitor comes due")?
        .parse()?;
    assert!((0..=60_000).contains(&due_in_ms), "{due_in_ms}");

    // Handed out: nothing is due until its next run.
    let (_, _, pending) = post(&api.router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!(pending, json!({"count": 0}));
    // Work lists with no pending devices answer an idle batch envelope.
    let (status, _, devices) = post(
        &api.router,
        "/probe/network-device/list",
        credentials.clone(),
    )
    .await?;
    assert_eq!(
        (status, devices),
        (StatusCode::OK, json!({"devices": [], "isFullBatch": false}))
    );
    let (status, headers, listed) =
        post(&api.router, "/ingestor/monitor/list", credentials.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        listed,
        json!({"data": [], "count": 0, "skip": 0, "limit": 10})
    );
    assert!(headers.get("x-oneuptime-synthetic-limit-applied").is_none());
    assert!(headers.get("x-oneuptime-monitors-due-in-ms").is_some());

    // A probe that asked for fewer than were due is not told when the next comes due.
    let next_case = node_case("port-default")?;
    let mut second = next_case.clone();
    second["row"]["monitorProjectId"] = json!(Uuid::new_v4().to_string());
    second["row"]["monitorId"] = json!(Uuid::new_v4().to_string());
    due_monitor(&api.pool, probe_id, &next_case).await?;
    due_monitor(&api.pool, probe_id, &second).await?;
    let (_, headers, listed) =
        post(&api.router, "/monitor/list", with(json!({"limit": 1}))).await?;
    assert_eq!(listed["count"], 1);
    assert!(headers.get("x-oneuptime-monitors-due-in-ms").is_none());

    // A busy lane answers an empty list.
    let mut held = Vec::new();
    while let Some(slot) = api
        .state
        .scheduling_limiter
        .try_acquire(ProbeSchedulingLane::MonitorList)
    {
        held.push(slot);
        assert!(held.len() <= 10_000, "the lane is limited");
    }
    let (_, _, busy) = post(&api.router, "/monitor/list", credentials.clone()).await?;
    assert_eq!(
        busy,
        json!({"data": [], "count": 0, "skip": 0, "limit": 10})
    );
    // So does a busy network device lane, to a probe that does not retry when busy.
    while let Some(slot) = api
        .state
        .scheduling_limiter
        .try_acquire(ProbeSchedulingLane::NetworkDevices)
    {
        held.push(slot);
        assert!(held.len() <= 20_000, "the lane is limited");
    }
    let (status, _, busy) = post(
        &api.router,
        "/probe/network-device/list",
        credentials.clone(),
    )
    .await?;
    assert_eq!((status, busy), (StatusCode::OK, json!({"devices": []})));
    drop(held);
    Ok(())
}

#[tokio::test]
async fn hands_a_probe_its_monitor_tests_as_node_does() -> TestResult {
    let Some(api) = api().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let probe_id = probe(&api.pool, &key).await?;
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'P', $2)"#,
    )
    .bind(project_id)
    .bind(format!("p-{project_id}"))
    .execute(&api.pool)
    .await?;
    let mut tests = Vec::new();
    for minutes in [3, 2, 1] {
        let id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTest" ("_id", "version", "projectId", "monitorType", "probeId", "isInQueue", "createdAt")
               VALUES ($1, 1, $2, 'Ping', $3, true, now() - make_interval(mins => $4))"#,
        )
        .bind(id)
        .bind(project_id)
        .bind(probe_id)
        .bind(minutes)
        .execute(&api.pool)
        .await?;
        tests.push(id.to_string());
    }
    let credentials =
        |limit: Value| json!({"probeId": probe_id.to_string(), "probeKey": key, "limit": limit});

    let (status, _, listed) =
        post(&api.router, "/monitor-test/list", credentials(json!("1"))).await?;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(listed["count"], 1);
    assert_eq!(listed["data"][0]["_id"], tests[0]);
    assert_eq!(listed["data"][0]["monitorType"], "Ping");
    let (_, _, listed) = post(&api.router, "/monitor-test/list", credentials(json!(1))).await?;
    assert_eq!(listed["data"][0]["_id"], tests[1]);
    let (_, _, listed) = post(&api.router, "/monitor-test/list", credentials(json!(0))).await?;
    assert_eq!(listed["data"][0]["_id"], tests[2]);
    let (_, _, listed) = post(&api.router, "/monitor-test/list", credentials(json!(true))).await?;
    assert_eq!(
        listed,
        json!({"data": [], "count": 0, "skip": 0, "limit": 10})
    );
    Ok(())
}

/// Makes every update of `table` fail, as a database refusing it would.
async fn refuse_updates(pool: &PgPool, table: &str) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"CREATE OR REPLACE FUNCTION "refuseUpdate"() RETURNS trigger AS $body$
           BEGIN RAISE EXCEPTION 'refused for the test'; END
           $body$ LANGUAGE plpgsql"#,
    )
    .execute(pool)
    .await?;
    sqlx::query(sqlx::AssertSqlSafe(format!(
        r#"CREATE TRIGGER "refuseUpdate" BEFORE UPDATE ON "{table}"
           FOR EACH ROW EXECUTE FUNCTION "refuseUpdate"()"#
    )))
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
async fn answers_failures_as_nodes_error_handler_does() -> TestResult {
    ou_testkit::trace_everything();
    let Some(api) = api().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let probe_id = probe(&api.pool, &key).await?;
    let credentials = json!({"probeId": probe_id.to_string(), "probeKey": key});
    let id = probe_id.to_string();

    // A heartbeat that cannot be written is logged, and the next request writes it.
    refuse_updates(&api.pool, "Probe").await?;
    let (status, _, _) = post(&api.router, "/alive", credentials.clone()).await?;
    assert_eq!(status, StatusCode::OK);
    let state = api.state.clone();
    let id_for_check = id.clone();
    let cleared = eventually(|| {
        let state = state.clone();
        let id = id_for_check.clone();
        async move { Ok(!state.is_last_alive_throttled(&id)) }
    })
    .await?;
    assert!(cleared, "a failed heartbeat is not throttled");

    // A claim, a count or a test claim that fails answers a 500 that does not say why.
    refuse_updates(&api.pool, "MonitorProbe").await?;
    due_monitor(&api.pool, probe_id, &node_case("ping-default")?).await?;
    let (status, _, failed) = post(&api.router, "/monitor/list", credentials.clone()).await?;
    assert_eq!(
        (status, failed),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": UNEXPLAINED})
        )
    );

    sqlx::query(r#"ALTER TABLE "NetworkDevice" RENAME TO "NetworkDeviceGone""#)
        .execute(&api.pool)
        .await?;
    let (status, _, failed) =
        post(&api.router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!(
        (status, failed),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": UNEXPLAINED})
        )
    );

    sqlx::query(r#"ALTER TABLE "MonitorTest" RENAME TO "MonitorTestGone""#)
        .execute(&api.pool)
        .await?;
    let (status, _, failed) = post(&api.router, "/monitor-test/list", credentials.clone()).await?;
    assert_eq!(
        (status, failed),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": UNEXPLAINED})
        )
    );

    // With the database gone, the probe is told to send its request again: it keeps the results,
    // traps and messages in it until then (#17705).
    api.pool.close().await;
    let (status, headers, failed) = post(&api.router, "/alive", credentials.clone()).await?;
    assert_eq!(
        (status, failed),
        (
            StatusCode::SERVICE_UNAVAILABLE,
            json!({"error": PROBE_NOT_LOOKED_UP_MESSAGE})
        )
    );
    assert_eq!(headers["retry-after"], "5");
    let (status, _, failed) = post(
        &api.router,
        "/register",
        json!({"registerProbeKey": register_key(), "probeKey": Uuid::new_v4().to_string(), "probeName": "X"}),
    )
    .await?;
    assert_eq!(
        (status, failed),
        (
            StatusCode::INTERNAL_SERVER_ERROR,
            json!({"error": UNEXPLAINED})
        )
    );
    Ok(())
}

/// `/monitor/pending-count` (`ProbePendingCount.ts`): counted in the work lane and kept; with a
/// count kept, a busy lane answers it instead of a 429 or a 0, which would scale the probe's
/// KEDA autoscaler down.
#[tokio::test]
async fn a_pending_count_is_kept_and_answers_for_a_busy_work_lane() -> TestResult {
    let Some(api) = api().await? else {
        return Ok(());
    };
    let cache: Arc<dyn ou_cache::CacheBackend> = Arc::new(ou_cache::LocalCacheBackend::new(100));
    let quick = ou_ingest::probe_scheduling::KeyedLimits {
        max_wait: std::time::Duration::from_millis(100),
        ..ou_ingest::probe_scheduling::KeyedLimits::probe_scheduling(1)
    };
    let state = api
        .state
        .clone()
        .with_pending_count_cache(Arc::clone(&cache))
        .with_scheduling_limiter(ProbeSchedulingLimiter::with_limits(
            quick,
            quick,
            quick,
            ou_ingest::probe_scheduling::KeyedLimits::monitor_tests(1),
        ));
    let router = probe_ingest::router(state.clone());
    let key = Uuid::new_v4().to_string();
    let probe_id = probe(&api.pool, &key).await?;
    due_monitor(&api.pool, probe_id, &node_case("website-default")?).await?;
    let credentials = json!({"probeId": probe_id.to_string(), "probeKey": key});
    let kept = format!("probe-pending-count-{probe_id}");

    // Counted, and kept for 15 minutes.
    let (status, _, pending) = post(&router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!((status, pending), (StatusCode::OK, json!({"count": 1})));
    assert_eq!(cache.get(&kept).await?.as_deref(), Some("1"));

    // The work lane busy: the count kept answers, at once.
    let held = state
        .scheduling_limiter
        .try_acquire(ProbeSchedulingLane::Work)
        .ok_or("the work lane has a slot")?;
    let asked = std::time::Instant::now();
    let (status, _, pending) = post(&router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!((status, pending), (StatusCode::OK, json!({"count": 1})));
    assert!(asked.elapsed() < std::time::Duration::from_secs(2));

    // None kept: busy is 429, with when to ask again.
    cache.delete(&kept).await?;
    let (status, headers, _) = post(&router, "/monitor/pending-count", credentials.clone()).await?;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert!(headers.contains_key("retry-after"));

    // The lane free again: counted, and kept again.
    drop(held);
    let (status, _, pending) = post(&router, "/monitor/pending-count", credentials).await?;
    assert_eq!((status, pending), (StatusCode::OK, json!({"count": 1})));
    assert_eq!(cache.get(&kept).await?.as_deref(), Some("1"));
    Ok(())
}

/// A synthetic monitor checked by `probe_id`, which was to check it `late` minutes ago.
async fn late_synthetic_monitor(
    pool: &PgPool,
    probe_id: Uuid,
    late: i32,
) -> Result<Uuid, Box<dyn Error>> {
    let mut case = node_case("website-default")?;
    let monitor_id = Uuid::new_v4();
    case["row"]["monitorId"] = json!(monitor_id);
    case["row"]["monitorType"] = json!("Synthetic Monitor");
    due_monitor(pool, probe_id, &case).await?;
    due_since(pool, probe_id, monitor_id, late).await?;
    Ok(monitor_id)
}

async fn due_since(
    pool: &PgPool,
    probe_id: Uuid,
    monitor_id: Uuid,
    late: i32,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        r#"UPDATE "MonitorProbe" SET "nextPingAt" = now() - make_interval(mins => $3)
           WHERE "probeId" = $1 AND "monitorId" = $2"#,
    )
    .bind(probe_id)
    .bind(monitor_id)
    .bind(late)
    .execute(pool)
    .await?;
    Ok(())
}

/// A probe that says at each check-in what its browser is like.
struct Browserless {
    id: Uuid,
    key: String,
}

impl Browserless {
    fn body(&self, extra: Value) -> Value {
        let mut body = json!({"probeId": self.id.to_string(), "probeKey": self.key});
        if let (Some(body), Some(extra)) = (body.as_object_mut(), extra.as_object()) {
            body.extend(extra.clone());
        }
        body
    }

    /// Checks in after `minutes` of running, with a browser or, for a reason, without one, and
    /// answers the jobs that were queued by it.
    async fn checks_in(
        &self,
        api: &Api,
        minutes: u64,
        no_browser: Option<&str>,
    ) -> Result<Vec<Value>, Box<dyn Error>> {
        api.jobs.clear();
        let diagnostics = json!({
            "instanceId": "probe-1",
            "uptimeSeconds": minutes * 60,
            "playwrightReady": no_browser.is_none(),
            "playwrightError": no_browser,
        });
        let (status, _, alive) = post(
            &api.router,
            "/alive",
            self.body(json!({ "diagnostics": diagnostics })),
        )
        .await?;
        assert_eq!((status, alive), (StatusCode::OK, json!({})));
        // Followed up behind the answer: given the time a job takes to be queued.
        for _ in 0..15 {
            if !api.jobs.snapshot().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
        Ok(api
            .jobs
            .snapshot()
            .into_iter()
            .map(|job| job.payload)
            .collect())
    }
}

const SAY_JOB: &str = "Monitor:SayWhetherAProbeCanCheck";

/// A synthetic monitor stays as it was when the only probe that checks it has no browser, so a
/// job has it say so: once for a reason, not while a browser may still be starting, nor for a
/// monitor that another probe checks, and until a probe is handed it again (#16934).
#[tokio::test]
async fn a_monitor_whose_only_probe_has_no_browser_says_so_until_a_probe_is_handed_it() -> TestResult
{
    let Some(api) = api().await? else {
        return Ok(());
    };
    let key = Uuid::new_v4().to_string();
    let browserless = Browserless {
        id: probe(&api.pool, &key).await?,
        key,
    };
    let other = probe(&api.pool, &Uuid::new_v4().to_string()).await?;
    let unchecked = late_synthetic_monitor(&api.pool, browserless.id, 20).await?;
    let checked_elsewhere = late_synthetic_monitor(&api.pool, browserless.id, 20).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorProbe" ("version", "projectId", "probeId", "monitorId", "nextPingAt")
           SELECT 1, "projectId", $1, "_id", now() + interval '1 minute'
           FROM "Monitor" WHERE "_id" = $2"#,
    )
    .bind(other)
    .bind(checked_elsewhere)
    .execute(&api.pool)
    .await?;
    let just_due = late_synthetic_monitor(&api.pool, browserless.id, 1).await?;
    let reason = "The browser runner did not answer.";

    assert!(browserless.checks_in(&api, 20, None).await?.is_empty());
    assert!(browserless
        .checks_in(&api, 1, Some(reason))
        .await?
        .is_empty());
    let queued = browserless.checks_in(&api, 20, Some(reason)).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0]["jobName"], SAY_JOB);
    assert_eq!(queued[0]["data"]["monitorIds"], json!([unchecked]));
    assert_eq!(queued[0]["data"]["reason"], reason);

    // Said: only another reason is news.
    sqlx::query(r#"UPDATE "Monitor" SET "noProbeCanCheckReason" = $2 WHERE "_id" = $1"#)
        .bind(unchecked)
        .bind(reason)
        .execute(&api.pool)
        .await?;
    assert!(browserless
        .checks_in(&api, 20, Some(reason))
        .await?
        .is_empty());
    let queued = browserless.checks_in(&api, 20, Some("No room.")).await?;
    assert_eq!(queued.len(), 1, "{queued:?}");
    assert_eq!(queued[0]["data"]["monitorIds"], json!([unchecked]));

    // The browser is back, and the probe asks for synthetic monitors again: the one that said
    // nobody checks it is handed out, and says so no more. One that nobody can ping goes on
    // saying it: it is handed out all the while (#17751).
    let pinged = late_synthetic_monitor(&api.pool, browserless.id, 20).await?;
    sqlx::query(
        r#"UPDATE "Monitor" SET "monitorType" = 'Ping', "noProbeCanCheckReason" = 'No pings.'
           WHERE "_id" = $1"#,
    )
    .bind(pinged)
    .execute(&api.pool)
    .await?;
    api.jobs.clear();
    let (status, _, listed) = post(
        &api.router,
        "/monitor/list",
        browserless.body(json!({"limit": 10, "syntheticLimit": 10})),
    )
    .await?;
    assert_eq!((status, &listed["count"]), (StatusCode::OK, &json!(4)));
    let queued: Vec<Value> = api
        .jobs
        .snapshot()
        .into_iter()
        .map(|job| job.payload)
        .filter(|job| job["jobName"] == SAY_JOB)
        .collect();
    assert_eq!(
        queued,
        [json!({"jobName": SAY_JOB, "data": {"monitorIds": [unchecked]}})]
    );
    assert_ne!(just_due, unchecked);
    Ok(())
}
