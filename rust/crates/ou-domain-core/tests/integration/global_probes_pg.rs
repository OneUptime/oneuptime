//! The list of the shared global probes, as the probe pickers and **Settings > Probes** ask for
//! it: searched, filtered, sorted and in pages. It never holds a probe of a project, nor a column
//! that is not shared.

use axum::body::Body;
use axum::http::{Request, StatusCode};
use axum::Router;
use http_body_util::BodyExt as _;
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, PgCoreStore};
use ou_testkit::or_skip;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use tower::ServiceExt as _;
use uuid::Uuid;

type TestResult<T = ()> = Result<T, Box<dyn Error>>;

/// The global probes: name, description, and whether a new monitor uses them by itself. The last
/// one was added last.
const GLOBAL: [(&str, &str, bool); 5] = [
    ("Zurich", "mountains", true),
    ("Auckland", "sea", false),
    ("Milan", "fashion", true),
    ("Berlin", "wall", false),
    ("Osaka", "sea food", false),
];

struct Probes {
    app: Router,
    signed_in: String,
}

impl Probes {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let project = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", name, slug, version) VALUES ($1, 'Acme', 'acme', 1)"#,
        )
        .bind(project)
        .execute(pool)
        .await?;
        let global = GLOBAL.map(|(name, description, is_used)| (name, description, is_used, None));
        // A project's own probe, and one that says it is global but has a project.
        let own = [
            ("Office", "sea", false, Some((project, false))),
            ("Harbour", "sea", false, Some((project, true))),
        ];
        for (minute, (name, description, is_used, owner)) in
            (0_i32..).zip(global.into_iter().chain(own))
        {
            sqlx::query(
                r#"INSERT INTO "Probe" ("_id", "projectId", "isGlobalProbe", name, slug, key,
                       description, "shouldAutoEnableProbeOnNewMonitors", "connectionStatus",
                       "probeVersion", "createdAt", version)
                   VALUES (gen_random_uuid(), $1, $2, $3, $3, $3, $4, $5, 'connected', '18.8.0',
                       timestamptz '2026-12-01' + make_interval(mins => $6), 1)"#,
            )
            .bind(owner.map(|(project, _)| project))
            .bind(owner.is_none_or(|(_, is_global)| is_global))
            .bind(name)
            .bind(description)
            .bind(is_used)
            .bind(minute)
            .execute(pool)
            .await?;
        }

        let resolver = Arc::new(InMemoryAuthResolver::new("global-probes"));
        let signed_in = resolver.sign_user_jwt(&UserSessionClaims {
            user_id: Uuid::new_v4().to_string(),
            is_master_admin: false,
            session_id: None,
            exp: Some(chrono::Utc::now().timestamp() + 3_600),
        })?;
        let app = build_router(Arc::new(CoreDomainState::with_in_memory_providers(
            CoreDomainConfig::default(),
            resolver,
            Arc::new(PgCoreStore::new(pool.clone())),
        )));
        Ok(Self { app, signed_in })
    }

    /// The answer to a list asked for with `page` (a query string) and `body`, as it is written.
    async fn asked(&self, page: &str, body: &str) -> TestResult<(StatusCode, Value)> {
        let request = Request::post(format!("/api/probe/global-probes{page}"))
            .header("authorization", format!("Bearer {}", self.signed_in))
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))?;
        let answer = self.app.clone().oneshot(request).await?;
        let status = answer.status();
        let body = answer.into_body().collect().await?.to_bytes();
        Ok((status, serde_json::from_slice(&body)?))
    }
}

#[tokio::test]
async fn the_global_probes_are_searched_filtered_sorted_and_paged() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let probes = Probes::new(&pool).await?;
    for (page, body, names, count) in [
        // The newest first, when no order is asked for.
        ("", "{}", "Osaka Berlin Milan Auckland Zurich", 5),
        (
            "",
            r#"{"sort":{"name":"ASC"}}"#,
            "Auckland Berlin Milan Osaka Zurich",
            5,
        ),
        (
            "",
            r#"{"sort":{"description":"DESC"}}"#,
            "Berlin Osaka Auckland Zurich Milan",
            5,
        ),
        // The column named first counts first.
        (
            "",
            r#"{"sort":{"shouldAutoEnableProbeOnNewMonitors":"DESC","name":"ASC"}}"#,
            "Milan Zurich Auckland Berlin Osaka",
            5,
        ),
        (
            "?skip=2&limit=2",
            r#"{"sort":{"name":"ASC"}}"#,
            "Milan Osaka",
            5,
        ),
        // A limit of 0 is the usual page.
        (
            "?limit=0",
            r#"{"sort":{"name":"ASC"}}"#,
            "Auckland Berlin Milan Osaka Zurich",
            5,
        ),
        (
            "",
            r#"{"sort":{"name":"ASC"},"query":{"_multiFieldSearch":
                {"_type":"MultiSearch","fields":["name","description"],"value":"SEA"}}}"#,
            "Auckland Osaka",
            2,
        ),
        (
            "",
            r#"{"query":{"description":{"_type":"Search","value":"food"}}}"#,
            "Osaka",
            1,
        ),
        (
            "",
            r#"{"sort":{"name":"ASC"},"query":{"name":
                {"_type":"Includes","value":["Milan","Berlin","Office"]}}}"#,
            "Berlin Milan",
            2,
        ),
        // No filter reaches a probe of a project.
        (
            "",
            r#"{"query":{"name":"Office","isGlobalProbe":false}}"#,
            "",
            0,
        ),
        ("", r#"{"query":{"name":"Harbour"}}"#, "", 0),
    ] {
        let (status, answer) = probes.asked(page, body).await?;
        assert_eq!(status, StatusCode::OK, "{body}: {answer}");
        let listed = answer["data"].as_array().ok_or("no list")?;
        let listed: Vec<&str> = listed.iter().filter_map(|p| p["name"].as_str()).collect();
        assert_eq!(listed.join(" "), names, "{page} {body}");
        assert_eq!(answer["count"], count, "{page} {body}");
    }
    Ok(())
}

#[tokio::test]
async fn a_list_of_the_global_probes_gives_what_is_shared_and_no_more() -> TestResult {
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let probes = Probes::new(&pool).await?;
    sqlx::query(
        r#"UPDATE "Probe" SET "lastAlive" = timestamptz '2026-12-02 03:04:05.678+00',
               "snmpTrapReceiver" = '{"isEnabled":true,"port":162,"userCount":4}'
           WHERE name = 'Zurich'"#,
    )
    .execute(&pool)
    .await?;
    let zurich = |select: Value| json!({ "query": { "name": "Zurich" }, "select": select });

    let usual = json!({
        "name": "Zurich",
        "description": "mountains",
        "lastAlive": { "_type": "DateTime", "value": "2026-12-02T03:04:05.678Z" },
        "iconFileId": null,
        "connectionStatus": "connected",
        "shouldAutoEnableProbeOnNewMonitors": true,
    });
    let report = json!({ "isEnabled": true, "port": 162, "refusals": [] });
    for (select, expected) in [
        (json!({}), usual.clone()),
        // What cannot be asked for is left out, as what is not asked for.
        (json!({ "key": true, "projectId": true }), usual),
        (
            json!({ "key": true, "name": true, "description": false }),
            json!({ "name": "Zurich" }),
        ),
        (
            json!({ "snmpTrapReceiver": true }),
            json!({ "snmpTrapReceiver": report }),
        ),
    ] {
        let (status, mut answer) = probes.asked("", &zurich(select).to_string()).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let probe = answer["data"][0].as_object_mut().ok_or("no probe")?;
        assert!(probe.remove("_id").is_some_and(|id| id.is_string()));
        assert_eq!(Value::Object(probe.clone()), expected);
    }
    // No report is no key.
    let (_, answer) = probes
        .asked(
            "",
            r#"{"query":{"name":"Milan"},"select":{"snmpTrapReceiver":true}}"#,
        )
        .await?;
    assert_eq!(answer["data"][0].get("snmpTrapReceiver"), None);

    for (page, body, refusal) in [
        (
            "",
            json!({ "query": { "key": "x" } }),
            "Global probes cannot be filtered on key.",
        ),
        (
            "",
            json!({ "query": { "name": { "_type": "MultiSearch", "fields": ["name", "key"],
                "value": "x" } } }),
            "Global probes cannot be searched on key.",
        ),
        (
            "",
            json!({ "sort": { "key": "ASC" } }),
            "Global probes cannot be sorted on key.",
        ),
        ("?limit=10001", json!({}), "Limit should be less than 10000"),
        (
            "",
            json!({ "skip": -1 }),
            "positiveNumber cannot be less than 0",
        ),
    ] {
        let (status, answer) = probes.asked(page, &body.to_string()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{page} {body}: {answer}");
        assert_eq!(answer["message"], refusal, "{page} {body}");
    }
    Ok(())
}
