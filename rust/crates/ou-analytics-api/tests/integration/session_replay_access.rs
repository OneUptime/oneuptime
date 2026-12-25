//! Which applications' session replays a caller reaches, on every route that reads them (#16845),
//! who sees the names of the people in them (#16848), and that nobody watches one without being in
//! the access log (#17234).
//!
//! A project holds two applications, each with a label of its own, its owners and a recorded
//! session. Every route is asked about both by callers whose permissions are limited by labels,
//! by ownership and by blocks, against real PostgreSQL and ClickHouse servers.

use crate::audit_p0_security::{
    add_user, build_live_router, perm, seed_labeled_project_resources, APP_A, APP_B, APP_MISSING,
    LABEL_A, LABEL_B,
};
use crate::common::{ndjson, send_json, MockClickHouse, TEST_TENANT_ID};
use axum::body::Body;
use axum::extract::ConnectInfo;
use axum::http::{Method, Request, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use ou_analytics_api::caller::AuthenticatedCallers;
use ou_analytics_api::read_scope::PgResourceScopeStore;
use ou_analytics_api::scope::SnappedWindowCache;
use ou_analytics_api::{analytics_router, AnalyticsApiState};
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims};
use ou_cache::{CacheBackend, LocalCacheBackend, ValkeyCacheBackend};
use ou_db_ch::{ClickHouseClient, ClickHouseConfig};
use ou_db_pg::{PermissionScope, PlanType, UserPermission, UserTenantAccessPermission};
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const NO_PERMISSION: &str = "You do not have the required permission to perform this action.";
const OUT_OF_REACH: &str = "You do not have access to session replays for this application.";

/// Owns `APP_A` themselves.
const OWNER: &str = "dd440000-0000-4000-8000-000000000001";
/// Owns nothing themselves.
pub(crate) const SOMEONE: &str = "dd440000-0000-4000-8000-000000000002";
/// Owns `APP_A`.
const TEAM_A: &str = "ee440000-0000-4000-8000-000000000001";
/// Owns `APP_B`.
const TEAM_B: &str = "ee440000-0000-4000-8000-000000000002";

const FINGERPRINT: &str = "fp-checkout";
pub(crate) const TABLES: [&str; 6] = [
    "RumSessionV1",
    "RumSessionChunkV1",
    "RumProductAnalyticsEventV1",
    "RumProductAnalyticsSessionV1",
    "RumProductAnalyticsUserV1",
    "ExceptionItemV3",
];

/// What the two applications hold: the application, the session only it recorded, the tab it was
/// recorded in, the person in it, their key and what they are called.
const RECORDED: [Recorded; 2] = [
    Recorded {
        app: APP_A,
        session: "s-a",
        tab: "tab-a",
        user_key: "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa",
        user: "alice@a.example",
        duration_ms: 1000,
    },
    Recorded {
        app: APP_B,
        session: "s-b",
        tab: "tab-b",
        user_key: "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb",
        user: "bob@b.example",
        duration_ms: 2000,
    },
];

/// Recorded under both applications: a browser makes session ids up.
const SHARED_SESSION: &str = "s-shared";

struct Recorded {
    app: &'static str,
    session: &'static str,
    tab: &'static str,
    user_key: &'static str,
    user: &'static str,
    duration_ms: i64,
}

/// Which of the two applications a list of permissions reaches.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Reach {
    Both,
    OnlyA,
    /// Neither, and the route turns the caller away at the door.
    Nothing,
}

impl Reach {
    fn holds(self, app: &str) -> bool {
        match self {
            Self::Both => true,
            Self::OnlyA => app == APP_A,
            Self::Nothing => false,
        }
    }

    /// The refusal a route held to one application answers for `app`, if it refuses.
    fn refusal(self, app: &str) -> Option<&'static str> {
        match self {
            Self::Nothing => Some(NO_PERMISSION),
            reach if reach.holds(app) => None,
            _ => Some(OUT_OF_REACH),
        }
    }
}

struct Caller {
    name: &'static str,
    user: &'static str,
    rows: Vec<UserPermission>,
    /// Whose sessions they list.
    lists: Reach,
    /// Whose recordings they play.
    watches: Reach,
    /// Whose signed-in users they see by name.
    names: Reach,
    /// Of whose users they may have the next session recorded.
    targets: Reach,
}

/// A grant over what its holder owns, or `team` when the grant came from it.
fn owned(name: &str, team: Option<&str>) -> UserPermission {
    UserPermission {
        scope: Some(PermissionScope::Owned),
        team_id: team.map(ToString::to_string),
        ..perm(name, &[], false)
    }
}

pub(crate) fn grant(name: &str) -> UserPermission {
    perm(name, &[], false)
}

fn labelled_grant(name: &str, label: &str) -> UserPermission {
    perm(name, &[label], false)
}

fn block(name: &str) -> UserPermission {
    perm(name, &[], true)
}

fn labelled_block(name: &str, label: &str) -> UserPermission {
    perm(name, &[label], true)
}

fn callers() -> Vec<Caller> {
    use Reach::{Both, Nothing, OnlyA};
    vec![
        Caller {
            name: "a project owner",
            user: SOMEONE,
            rows: vec![grant("ProjectOwner")],
            lists: Both,
            watches: Both,
            names: Both,
            targets: Both,
        },
        // The case of #16845: every session may be listed, the recordings of one label played.
        Caller {
            name: "a lister who plays what carries a label",
            user: SOMEONE,
            rows: vec![
                grant("ReadRumSessionReplay"),
                labelled_grant("ReadRumSessionReplayPayload", LABEL_A),
            ],
            lists: Both,
            watches: OnlyA,
            names: OnlyA,
            targets: Nothing,
        },
        Caller {
            name: "a lister of what carries a label",
            user: SOMEONE,
            rows: vec![labelled_grant("ReadRumSessionReplay", LABEL_A)],
            lists: OnlyA,
            watches: Nothing,
            names: Nothing,
            targets: Nothing,
        },
        // Of #16848: this permission alone names people. There is no other to hold.
        Caller {
            name: "a player of every recording",
            user: SOMEONE,
            rows: vec![grant("ReadRumSessionReplayPayload")],
            lists: Both,
            watches: Both,
            names: Both,
            targets: Nothing,
        },
        Caller {
            name: "a lister who plays what they own",
            user: OWNER,
            rows: vec![
                grant("ReadRumSessionReplay"),
                owned("ReadRumSessionReplayPayload", None),
            ],
            lists: Both,
            watches: OnlyA,
            names: OnlyA,
            targets: Nothing,
        },
        // Their other team owns the other application, by a permission that plays nothing.
        Caller {
            name: "a player of what their team owns",
            user: SOMEONE,
            rows: vec![
                owned("ReadRumSessionReplayPayload", Some(TEAM_A)),
                owned("ReadRumSessionReplayAudit", Some(TEAM_B)),
            ],
            lists: OnlyA,
            watches: OnlyA,
            names: OnlyA,
            targets: Nothing,
        },
        Caller {
            name: "a project admin kept from a label",
            user: SOMEONE,
            rows: vec![
                grant("ProjectAdmin"),
                labelled_block("ReadRumSessionReplayPayload", LABEL_B),
            ],
            lists: OnlyA,
            watches: OnlyA,
            names: OnlyA,
            targets: Both,
        },
        Caller {
            name: "an owner by labels kept from one of them",
            user: SOMEONE,
            rows: vec![
                perm("RumAdmin", &[LABEL_A, LABEL_B], false),
                labelled_block("RumAdmin", LABEL_B),
            ],
            lists: OnlyA,
            watches: OnlyA,
            names: OnlyA,
            targets: OnlyA,
        },
        Caller {
            name: "a project owner kept from recordings",
            user: SOMEONE,
            rows: vec![grant("ProjectOwner"), block("ReadRumSessionReplayPayload")],
            lists: Nothing,
            watches: Nothing,
            names: Nothing,
            targets: Both,
        },
        // Listing is not among what a recording is played by, so a block on it keeps nobody from
        // a recording they were sent to.
        Caller {
            name: "a player kept from the list",
            user: SOMEONE,
            rows: vec![
                grant("ReadRumSessionReplayPayload"),
                block("ReadRumSessionReplay"),
            ],
            lists: Nothing,
            watches: Both,
            names: Both,
            targets: Nothing,
        },
        Caller {
            name: "a telemetry admin",
            user: SOMEONE,
            rows: vec![grant("TelemetryAdmin")],
            lists: Both,
            watches: Both,
            names: Nothing,
            targets: Both,
        },
        Caller {
            name: "an editor of what carries a label",
            user: SOMEONE,
            rows: vec![labelled_grant("EditRumApplication", LABEL_A)],
            lists: Nothing,
            watches: Nothing,
            names: Nothing,
            targets: OnlyA,
        },
        Caller {
            name: "a member of the product",
            user: SOMEONE,
            rows: vec![grant("RumMember"), grant("RumViewer")],
            lists: Nothing,
            watches: Nothing,
            names: Nothing,
            targets: Nothing,
        },
        // Reads every operational resource, which people in recordings are not.
        Caller {
            name: "a holder of the wildcard",
            user: SOMEONE,
            rows: vec![grant("ReadAllOperationalResources")],
            lists: Nothing,
            watches: Nothing,
            names: Nothing,
            targets: Nothing,
        },
    ]
}

pub(crate) fn clickhouse_time(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M:%S").to_string()
}

pub(crate) async fn insert(client: &ClickHouseClient, table: &str, row: Value) -> TestResult {
    client
        .insert_json_each_row_bytes(table, format!("{row}\n").as_bytes())
        .await?;
    Ok(())
}

/// One session of `recorded`'s application under `session_id`: its header, its one chunk and what
/// product analytics keeps of it.
async fn record_session(
    client: &ClickHouseClient,
    recorded: &Recorded,
    session_id: &str,
) -> TestResult {
    let at = clickhouse_time(Utc::now() - Duration::minutes(5));
    let keep = clickhouse_time(Utc::now() + Duration::days(30));
    insert(
        client,
        "RumSessionV1",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": recorded.app,
            "primaryEntityId": recorded.app,
            "primaryEntityType": "RealUserMonitor",
            "sessionId": session_id,
            "version": 1,
            "startTime": at,
            "endTime": at,
            "durationMs": recorded.duration_ms,
            "chunkCount": 1,
            "isFinalized": true,
            "entryUrl": format!("https://{}.example/", recorded.app),
            "exceptionFingerprints": [FINGERPRINT],
            "identifiedUserKey": recorded.user_key,
            "identifiedUserLabel": recorded.user,
            "identifiedUserTraits": { "plan": recorded.user },
            "retentionDate": keep,
        }),
    )
    .await?;
    insert(
        client,
        "RumSessionChunkV1",
        json!({
            "_id": Uuid::new_v4().to_string(),
            "createdAt": at,
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": recorded.app,
            "primaryEntityId": recorded.app,
            "primaryEntityType": "RealUserMonitor",
            "sessionId": session_id,
            "tabId": recorded.tab,
            "chunkIndex": 0,
            "version": 1,
            "sessionStartTime": at,
            "chunkStartTime": at,
            "chunkEndTime": at,
            "payloadEncoding": "raw",
            "payload": json!([{ "recordedBy": recorded.app }]).to_string(),
            "retentionDate": keep,
        }),
    )
    .await?;
    insert(
        client,
        "RumProductAnalyticsSessionV1",
        json!({
            "projectId": TEST_TENANT_ID,
            "rumApplicationId": recorded.app,
            "startTime": at,
            "endTime": at,
            "sessionId": session_id,
            "identifiedUserKey": recorded.user_key,
            "pages": ["/"],
            "isFinalized": true,
            "replayRetentionDate": keep,
        }),
    )
    .await
}

/// The two applications' owners, and the two people who watch recordings.
pub(crate) async fn seed_people(pool: &PgPool) -> TestResult {
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    for (user, name) in [(OWNER, "owner"), (SOMEONE, "someone")] {
        sqlx::query(
            r#"INSERT INTO "User" ("_id", "version", "name", "slug", "email")
               VALUES ($1::uuid, 1, $2, $2, $2 || '@example.com')"#,
        )
        .bind(user)
        .bind(name)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "RumApplicationOwnerUser"
             ("_id", "version", "projectId", "rumApplicationId", "userId")
           VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid)"#,
    )
    .bind(Uuid::new_v4())
    .bind(TEST_TENANT_ID)
    .bind(APP_A)
    .bind(OWNER)
    .execute(&mut *conn)
    .await?;
    for (app, team) in [(APP_A, TEAM_A), (APP_B, TEAM_B)] {
        sqlx::query(
            r#"INSERT INTO "RumApplicationOwnerTeam"
                 ("_id", "version", "projectId", "rumApplicationId", "teamId")
               VALUES ($1, 1, $2::uuid, $3::uuid, $4::uuid)"#,
        )
        .bind(Uuid::new_v4())
        .bind(TEST_TENANT_ID)
        .bind(app)
        .bind(team)
        .execute(&mut *conn)
        .await?;
    }
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(())
}

pub(crate) fn auth_resolver(project_id: &str) -> Arc<InMemoryAuthResolver> {
    let resolver = Arc::new(InMemoryAuthResolver::new("session-replay-access"));
    resolver.add_project(ProjectAuthState {
        project_id: project_id.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Growth),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver
}

/// A read of one application's sessions, by its path and what it asks besides the application and
/// the time.
fn list_reads(session_id: &str, user_key: &str) -> Vec<(&'static str, Value)> {
    vec![
        ("session-replay/list", json!({})),
        ("session-replay/users", json!({})),
        ("session-replay/user-flow", json!({})),
        ("session-replay/ingest-status", json!({})),
        (
            "session-replay/summaries",
            json!({ "sessionIds": [session_id] }),
        ),
        ("product-analytics/summary", json!({})),
        ("product-analytics/trend", json!({})),
        (
            "product-analytics/breakdown",
            json!({ "dimension": "browserName" }),
        ),
        ("product-analytics/people", json!({})),
        (
            "product-analytics/person",
            json!({ "personKey": format!("u:{user_key}") }),
        ),
        ("product-analytics/event-names", json!({})),
        (
            "product-analytics/event-trend",
            json!({ "eventName": "checkout" }),
        ),
        (
            "product-analytics/event-breakdown",
            json!({ "eventName": "checkout", "property": "plan" }),
        ),
        (
            "product-analytics/event-properties",
            json!({ "eventName": "checkout" }),
        ),
        (
            "product-analytics/funnel",
            json!({ "steps": ["visit", "checkout"] }),
        ),
        ("product-analytics/retention", json!({})),
    ]
}

/// The reads that name signed-in users, to those who may see who they are. A user flow names the
/// one it is narrowed to, as its own test says.
const NAMING_READS: [&str; 5] = [
    "session-replay/list",
    "session-replay/users",
    "session-replay/manifest",
    "product-analytics/people",
    "product-analytics/person",
];

/// Asks `path` below `/telemetry/rum/` as `token`.
pub(crate) async fn ask(
    router: &Router,
    token: &str,
    path: &str,
    body: Value,
) -> Result<(StatusCode, String), Box<dyn std::error::Error>> {
    send_json(
        router,
        Method::POST,
        &format!("/telemetry/rum/{path}"),
        &[("authorization", token), ("tenantid", TEST_TENANT_ID)],
        Some(body),
    )
    .await
}

/// Checks that an answer is a success, or the refusal expected.
fn assert_answers(
    (status, body): &(StatusCode, String),
    refusal: Option<&str>,
    asked: &str,
) -> TestResult {
    match refusal {
        None => assert_eq!(*status, StatusCode::OK, "{asked}: {body}"),
        Some(words) => assert_eq!(
            (*status, serde_json::from_str::<Value>(body)?),
            (
                StatusCode::UNPROCESSABLE_ENTITY,
                json!({ "message": words })
            ),
            "{asked}"
        ),
    }
    Ok(())
}

/// The applications of the sessions an answer lists.
fn apps_of(body: &str) -> Result<BTreeSet<String>, Box<dyn std::error::Error>> {
    Ok(serde_json::from_str::<Value>(body)?["sessions"]
        .as_array()
        .ok_or("no sessions")?
        .iter()
        .filter_map(|session| session["rumApplicationId"].as_str())
        .map(ToString::to_string)
        .collect())
}

#[tokio::test]
async fn every_route_is_held_to_the_applications_its_callers_permissions_reach() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    seed_people(&pool).await?;
    for recorded in &RECORDED {
        record_session(&clickhouse, recorded, recorded.session).await?;
    }
    let resolver = auth_resolver(TEST_TENANT_ID);
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool, true);
    let window = [
        (Utc::now() - Duration::hours(1)).to_rfc3339_opts(SecondsFormat::Millis, true),
        (Utc::now() + Duration::minutes(5)).to_rfc3339_opts(SecondsFormat::Millis, true),
    ];

    for caller in callers() {
        let token = add_user(&resolver, TEST_TENANT_ID, caller.user, caller.rows.clone())?;
        for recorded in &RECORDED {
            let other = RECORDED.iter().find(|other| other.app != recorded.app);
            // Who is in the sessions is told to those who may see it, and of no other application.
            let assert_names = |body: &str, path: &str, asked: &str| {
                assert_eq!(
                    body.contains(recorded.user),
                    NAMING_READS.contains(&path) && caller.names.holds(recorded.app),
                    "{asked}: {body}"
                );
                assert!(
                    other.is_none_or(
                        |other| !body.contains(other.user) && !body.contains(other.session)
                    ),
                    "{asked}: {body}"
                );
            };

            // The routes of one application, by whether its sessions may be listed.
            for (path, mut body) in list_reads(recorded.session, recorded.user_key) {
                body["rumApplicationId"] = json!(recorded.app);
                body["startTime"] = json!(window[0]);
                body["endTime"] = json!(window[1]);
                let asked = format!("{} asks {path} of {}", caller.name, recorded.app);
                let answer = ask(&router, &token, path, body).await?;
                // The one list a reader of who watched recordings may ask for too.
                let refusal = if path == "session-replay/summaries"
                    && caller
                        .rows
                        .iter()
                        .any(|row| row.permission == "ReadRumSessionReplayAudit")
                {
                    None
                } else {
                    caller.lists.refusal(recorded.app)
                };
                assert_answers(&answer, refusal, &asked)?;
                if refusal.is_none() {
                    assert_names(&answer.1, path, &asked);
                }
            }

            // The recording itself, whether or not the request names its application.
            for body in [json!({}), json!({ "rumApplicationId": recorded.app })] {
                for path in ["manifest", "chunks", "views"] {
                    let mut body = body.clone();
                    body["sessionId"] = json!(recorded.session);
                    body["tabId"] = json!(recorded.tab);
                    body["chunkIndexes"] = json!([0]);
                    let path = format!("session-replay/{path}");
                    let asked = format!("{} asks {path} of {}", caller.name, recorded.app);
                    let answer = ask(&router, &token, &path, body).await?;
                    let refusal = caller.watches.refusal(recorded.app);
                    assert_answers(&answer, refusal, &asked)?;
                    if refusal.is_none() {
                        assert_names(&answer.1, &path, &asked);
                        assert_eq!(
                            answer.1.contains("recordedBy"),
                            path.ends_with("chunks"),
                            "{asked}"
                        );
                    }
                }
            }

            // Another application's name does not open a recording.
            if let Some(other) = other.filter(|other| caller.watches.holds(other.app)) {
                let (status, body) = ask(
                    &router,
                    &token,
                    "session-replay/manifest",
                    json!({ "sessionId": recorded.session, "rumApplicationId": other.app }),
                )
                .await?;
                assert_eq!(status, StatusCode::NOT_FOUND, "{}: {body}", caller.name);
            }

            let answer = ask(
                &router,
                &token,
                "session-replay/target",
                json!({ "rumApplicationId": recorded.app, "action": "status", "userRef": "u" }),
            )
            .await?;
            assert_answers(
                &answer,
                caller.targets.refusal(recorded.app),
                &format!("{} asks target of {}", caller.name, recorded.app),
            )?;
        }

        // The routes over every application answer those whose sessions may be listed.
        let listed: BTreeSet<String> = RECORDED
            .iter()
            .filter(|recorded| caller.lists.holds(recorded.app))
            .map(|recorded| recorded.app.to_string())
            .collect();
        for (path, body) in [
            (
                "session-replay/resolve",
                json!({ "sessionIds": ["s-a", "s-b", "s-nowhere"] }),
            ),
            (
                "session-replay/for-exception",
                json!({ "fingerprint": FINGERPRINT, "startTime": window[0], "endTime": window[1] }),
            ),
        ] {
            let asked = format!("{} asks {path}", caller.name);
            let answer = ask(&router, &token, path, body).await?;
            let refusal = (caller.lists == Reach::Nothing).then_some(NO_PERMISSION);
            assert_answers(&answer, refusal, &asked)?;
            if refusal.is_none() {
                assert_eq!(apps_of(&answer.1)?, listed, "{asked}");
            }
        }

        // An application that is not there is refused in the words of one out of reach.
        if caller.lists != Reach::Nothing {
            let answer = ask(
                &router,
                &token,
                "session-replay/list",
                json!({ "rumApplicationId": APP_MISSING }),
            )
            .await?;
            assert_answers(&answer, Some(OUT_OF_REACH), caller.name)?;
        }
    }
    Ok(())
}

/// A caller who may not list sessions, and may ask about them on the pages that name them: they
/// are told nothing, and not turned away.
#[tokio::test]
async fn those_who_may_not_list_sessions_are_told_nothing_about_them() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    let mock = MockClickHouse::start(|_| {
        (
            200,
            ndjson(&[json!({ "sessionId": "s-a", "sessionApp": APP_A })]),
        )
    })
    .await?;
    let resolver = auth_resolver(TEST_TENANT_ID);
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool, true);

    let log_reader = add_user(
        &resolver,
        TEST_TENANT_ID,
        SOMEONE,
        vec![grant("ReadTelemetryServiceLog")],
    )?;
    let answer = ask(
        &router,
        &log_reader,
        "session-replay/resolve",
        json!({ "sessionIds": ["s-a"] }),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    assert_eq!(
        serde_json::from_str::<Value>(&answer.1)?,
        json!({ "sessions": [], "isApplicationScopeTruncated": false })
    );

    let auditor = add_user(
        &resolver,
        TEST_TENANT_ID,
        OWNER,
        vec![labelled_grant("ReadRumSessionReplayAudit", LABEL_A)],
    )?;
    let summaries = |app: &str| json!({ "rumApplicationId": app, "sessionIds": ["s-a"] });
    let answer = ask(
        &router,
        &auditor,
        "session-replay/summaries",
        summaries(APP_A),
    )
    .await?;
    assert_eq!(answer.0, StatusCode::OK, "{}", answer.1);
    assert_eq!(
        serde_json::from_str::<Value>(&answer.1)?,
        json!({ "sessions": [] })
    );
    let answer = ask(
        &router,
        &auditor,
        "session-replay/summaries",
        summaries(APP_B),
    )
    .await?;
    assert_answers(&answer, Some(OUT_OF_REACH), "an auditor asks of APP_B")?;

    for (token, path) in [
        (&log_reader, "session-replay/summaries"),
        (&log_reader, "session-replay/list"),
        (&auditor, "session-replay/resolve"),
        (&auditor, "session-replay/list"),
        (&auditor, "session-replay/views"),
    ] {
        let answer = ask(&router, token, path, summaries(APP_A)).await?;
        assert_answers(&answer, Some(NO_PERMISSION), path)?;
    }
    assert_eq!(mock.request_count(), 0, "nothing is read for them");
    Ok(())
}

/// A browser makes a session's id up, so two applications can hold the same one. It never leads
/// from one application to the other's recording, nor tells that the other has it.
#[tokio::test]
async fn an_id_two_applications_share_opens_the_one_its_reader_may_see() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    for recorded in &RECORDED {
        record_session(&clickhouse, recorded, recorded.session).await?;
        record_session(&clickhouse, recorded, SHARED_SESSION).await?;
    }
    let resolver = auth_resolver(TEST_TENANT_ID);
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool, true);
    let of_both = add_user(
        &resolver,
        TEST_TENANT_ID,
        OWNER,
        vec![grant("ReadRumSessionReplayPayload")],
    )?;
    let of_a = add_user(
        &resolver,
        TEST_TENANT_ID,
        SOMEONE,
        vec![labelled_grant("ReadRumSessionReplayPayload", LABEL_A)],
    )?;

    // Which application a log line's session belongs to cannot be told, whoever asks: were the
    // reader's applications alone counted, the one who sees `APP_A` would be sent there.
    for (token, resolved) in [(&of_both, vec!["s-b", "s-a"]), (&of_a, vec!["s-a"])] {
        let (status, body) = ask(
            &router,
            token,
            "session-replay/resolve",
            json!({ "sessionIds": ["s-b", SHARED_SESSION, "s-a"] }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer: Value = serde_json::from_str(&body)?;
        let ids: Vec<&str> = answer["sessions"]
            .as_array()
            .ok_or("no sessions")?
            .iter()
            .filter_map(|session| session["sessionId"].as_str())
            .collect();
        assert_eq!(ids, resolved, "{body}");
    }

    for path in ["manifest", "chunks", "views"] {
        let path = format!("session-replay/{path}");
        let session = |app: Option<&str>| {
            json!({
                "sessionId": SHARED_SESSION,
                "rumApplicationId": app,
                "tabId": "tab-a",
                "chunkIndexes": [0],
            })
        };
        let (status, body) = ask(&router, &of_a, &path, session(None)).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{path}: {body}");
        assert!(
            body.contains("recorded under more than one application"),
            "{path}: {body}"
        );
        let answer = ask(&router, &of_a, &path, session(Some(APP_B))).await?;
        assert_answers(&answer, Some(OUT_OF_REACH), &path)?;
        let (status, body) = ask(&router, &of_a, &path, session(Some(APP_A))).await?;
        assert_eq!(status, StatusCode::OK, "{path}: {body}");
        assert!(!body.contains(APP_B) && !body.contains("tab-b"), "{body}");
        match path.as_str() {
            "session-replay/manifest" => {
                let manifest: Value = serde_json::from_str(&body)?;
                let header = &manifest["header"];
                assert_eq!(header["rumApplicationId"], APP_A, "{body}");
                assert_eq!(header["identifiedUserLabel"], "alice@a.example", "{body}");
                assert_eq!(manifest["tabs"].as_array().map(Vec::len), Some(1));
            }
            "session-replay/chunks" => assert!(body.contains(APP_A), "{body}"),
            _ => {}
        }
    }

    // A list, a summary and a user flow of one application hold its own session of that id.
    for (token, recorded) in [
        (&of_a, &RECORDED[0]),
        (&of_both, &RECORDED[0]),
        (&of_both, &RECORDED[1]),
    ] {
        for (path, body) in [
            ("session-replay/list", json!({})),
            (
                "session-replay/summaries",
                json!({ "sessionIds": [SHARED_SESSION] }),
            ),
            ("session-replay/user-flow", json!({})),
        ] {
            let mut body = body;
            body["rumApplicationId"] = json!(recorded.app);
            let (status, body) = ask(&router, token, path, body).await?;
            assert_eq!(status, StatusCode::OK, "{path}: {body}");
            let answer: Value = serde_json::from_str(&body)?;
            let durations: Vec<i64> = answer["sessions"]
                .as_array()
                .ok_or("no sessions")?
                .iter()
                .filter(|session| session["sessionId"] == SHARED_SESSION)
                .filter_map(|session| session["durationMs"].as_i64())
                .collect();
            assert_eq!(durations, [recorded.duration_ms], "{path}: {body}");
        }
    }
    Ok(())
}

/// Narrowed to one person, a user flow is refused when who they are may not be asked, and says
/// who they are to those who may see it.
#[tokio::test]
async fn a_user_flow_names_and_looks_up_only_those_its_reader_may_see() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    for recorded in &RECORDED {
        record_session(&clickhouse, recorded, recorded.session).await?;
    }
    let resolver = auth_resolver(TEST_TENANT_ID);
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool, true);
    // Lists every session, and sees who is in those of `APP_A`.
    let token = add_user(
        &resolver,
        TEST_TENANT_ID,
        SOMEONE,
        vec![
            grant("ReadRumSessionReplay"),
            labelled_grant("ReadRumSessionReplayPayload", LABEL_A),
        ],
    )?;
    let flow = |app: &str, filters: Value| {
        ask(
            &router,
            &token,
            "session-replay/user-flow",
            json!({ "rumApplicationId": app, "filters": filters }),
        )
    };

    for recorded in &RECORDED {
        let sees_who = recorded.app == APP_A;
        for filters in [
            json!({ "sessionId": recorded.session }),
            json!({ "identifiedUserKey": recorded.user_key }),
        ] {
            let (status, body) = flow(recorded.app, filters.clone()).await?;
            assert_eq!(status, StatusCode::OK, "{filters}: {body}");
            let answer: Value = serde_json::from_str(&body)?;
            assert_eq!(answer["sessions"].as_array().map(Vec::len), Some(1));
            assert_eq!(
                answer["scope"].get("identifiedUserLabel"),
                sees_who.then_some(&json!(recorded.user)),
                "{filters}: {body}"
            );
        }

        // Asking by name tells whether somebody of that name was there.
        let (status, body) =
            flow(recorded.app, json!({ "identifiedUserRef": recorded.user })).await?;
        if sees_who {
            assert_eq!(status, StatusCode::OK, "{body}");
        } else {
            assert_eq!(status, StatusCode::BAD_REQUEST, "{body}");
            assert_eq!(
                serde_json::from_str::<Value>(&body)?["message"],
                "Your role cannot read end-user identity, so it cannot look a user up by their reference. Pick them from the list of users instead. Ask a Project Admin for the \"Watch Session Replays\" permission."
            );
        }

        // On a list it is left out, and the answer says so.
        let (status, body) = ask(
            &router,
            &token,
            "session-replay/list",
            json!({
                "rumApplicationId": recorded.app,
                "filters": { "identifiedUserRef": "nobody@example.com" },
            }),
        )
        .await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        let answer: Value = serde_json::from_str(&body)?;
        let (sessions, ignored) = if sees_who {
            (0, json!([]))
        } else {
            (1, json!(["identifiedUserRef"]))
        };
        assert_eq!(answer["sessions"].as_array().map(Vec::len), Some(sessions));
        assert_eq!(answer["ignoredFilters"], ignored, "{body}");

        // The key every row carries narrows it for everyone.
        let (_, body) = ask(
            &router,
            &token,
            "session-replay/list",
            json!({
                "rumApplicationId": recorded.app,
                "filters": { "identifiedUserKey": "c".repeat(64) },
            }),
        )
        .await?;
        let answer: Value = serde_json::from_str(&body)?;
        assert_eq!(answer["sessions"], json!([]), "{body}");
        assert_eq!(answer["ignoredFilters"], json!([]), "{body}");
    }

    for (filters, words) in [
        (
            json!({ "identifiedUserRef": " " }),
            "identifiedUserRef must be a non-empty string of at most 512 characters.",
        ),
        (
            json!({ "identifiedUserKey": "ABC" }),
            "identifiedUserKey must be a 64-character lowercase hex key.",
        ),
        (
            json!({ "visitorId": "v-1" }),
            "visitorId must be a 32-character lowercase hex visitor id.",
        ),
        (
            json!({ "sessionId": "s-a", "visitorId": "v-1" }),
            "Narrow a user flow by one of identifiedUserRef, identifiedUserKey, visitorId, sessionId at a time.",
        ),
    ] {
        let (status, body) = flow(APP_B, filters.clone()).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST, "{filters}: {body}");
        assert_eq!(serde_json::from_str::<Value>(&body)?["message"], words);
    }
    Ok(())
}

/// How long somebody watched is written by them alone, while they may still watch, and never
/// goes back.
#[tokio::test]
async fn a_heartbeat_writes_only_its_senders_own_view() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    seed_people(&pool).await?;
    let mock = MockClickHouse::start(|_| (200, String::new())).await?;
    let resolver = auth_resolver(TEST_TENANT_ID);
    let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool.clone(), true);

    let mut views = Vec::new();
    for (viewer, app) in [(SOMEONE, APP_A), (SOMEONE, APP_B), (OWNER, APP_A)] {
        let view = Uuid::new_v4().to_string();
        sqlx::query(
            r#"INSERT INTO "RumSessionReplayView"
                 ("_id", "version", "projectId", "rumApplicationId", "sessionId",
                  "viewedByUserId", "viewedAt", "secondsWatched")
               VALUES ($1::uuid, 1, $2::uuid, $3::uuid, 's-1', $4::uuid, NOW(), 0)"#,
        )
        .bind(&view)
        .bind(TEST_TENANT_ID)
        .bind(app)
        .bind(viewer)
        .execute(&pool)
        .await?;
        views.push(view);
    }
    let [own, own_out_of_reach, somebody_elses] = &views[..] else {
        return Err("three views".into());
    };

    let someone = add_user(
        &resolver,
        TEST_TENANT_ID,
        SOMEONE,
        vec![labelled_grant("ReadRumSessionReplayPayload", LABEL_A)],
    )?;
    let server_admin = format!(
        "Bearer {}",
        resolver.sign_user_jwt(&UserSessionClaims {
            user_id: Uuid::new_v4().to_string(),
            session_id: None,
            is_master_admin: true,
            exp: None,
        })?
    );
    let beat = |token: &str, view: &str, seconds: f64| {
        let token = token.to_string();
        let body = json!({ "viewId": view, "secondsWatched": seconds });
        let router = router.clone();
        async move { ask(&router, &token, "session-replay/heartbeat", body).await }
    };

    for (seconds, watched) in [(44.0, 30), (20.0, 30), (61.0, 60)] {
        let (status, body) = beat(&someone, own, seconds).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(
            serde_json::from_str::<Value>(&body)?,
            json!({ "secondsWatched": watched })
        );
    }
    assert_answers(
        &beat(&someone, own_out_of_reach, 60.0).await?,
        Some(OUT_OF_REACH),
        "a view of an application since out of reach",
    )?;
    let no_such_view = Some("You do not have access to this session replay view.");
    let nowhere = Uuid::new_v4().to_string();
    for (token, view, asked) in [
        (&someone, somebody_elses, "somebody else's view"),
        (&someone, &nowhere, "a view that is not there"),
        (&server_admin, somebody_elses, "a server admin"),
    ] {
        assert_answers(&beat(token, view, 60.0).await?, no_such_view, asked)?;
    }

    let written: Vec<(String, i32)> = sqlx::query_as(
        r#"SELECT "_id"::text, "secondsWatched" FROM "RumSessionReplayView"
           WHERE "secondsWatched" > 0"#,
    )
    .fetch_all(&pool)
    .await?;
    assert_eq!(written, [(own.clone(), 60)]);
    Ok(())
}

/// Why a session has nothing to play is said to those who may watch the application it was
/// recorded under. To anyone else there is no such session.
#[tokio::test]
async fn why_a_recording_is_gone_is_told_only_to_those_who_could_watch_it() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let Some(valkey_url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    // A project of its own, as its key is in the one Valkey every test shares.
    let project = Uuid::new_v4().to_string();
    seed_labeled_project_resources(&pool, &project).await?;
    let mock = MockClickHouse::start(|request| {
        let started = DateTime::parse_from_rfc3339("2026-05-01T10:00:00Z")
            .map(|at| at.timestamp_millis())
            .unwrap_or_default();
        let gone = request.contains("expiredAtMs") && !request.contains("s-never");
        (
            200,
            if gone {
                ndjson(&[json!({
                    "sessionApp": APP_B,
                    "startedAtMs": started,
                    "expiredAtMs": started + 30 * 86_400_000,
                })])
            } else {
                String::new()
            },
        )
    })
    .await?;

    let resolver = auth_resolver(&project);
    let of_both = add_user(
        &resolver,
        &project,
        OWNER,
        vec![
            labelled_grant("ReadRumSessionReplayPayload", LABEL_A),
            labelled_grant("ReadRumSessionReplayPayload", LABEL_B),
        ],
    )?;
    let of_a = add_user(
        &resolver,
        &project,
        SOMEONE,
        vec![labelled_grant("ReadRumSessionReplayPayload", LABEL_A)],
    )?;

    let erased_key = format!("replay:erased:{project}");
    let kept_for = std::time::Duration::from_secs(120);
    let valkey = Arc::new(ValkeyCacheBackend::connect(&valkey_url).await?);
    let local = Arc::new(LocalCacheBackend::new(16));
    local
        .set(&format!("{erased_key}:s-erased"), "1".to_string(), kept_for)
        .await?;
    valkey
        .set_add_with_expiry(&erased_key, "s-erased", kept_for)
        .await?;

    let caches: [Arc<dyn CacheBackend>; 2] = [valkey.clone(), local];
    for cache in caches {
        let clickhouse = ClickHouseClient::new(ClickHouseConfig::new(mock.url.clone()))?;
        let callers = Arc::new(AuthenticatedCallers::new(
            Arc::clone(&resolver) as Arc<_>,
            Arc::new(PgResourceScopeStore::new(pool.clone())),
        ));
        let router = analytics_router(Arc::new(
            AnalyticsApiState::new(clickhouse, callers)
                .with_cache(SnappedWindowCache::new(Arc::clone(&cache))),
        ));
        let nothing = "not-found: No session replay exists with this id in this project.";
        let erased = "erased: This recording was erased by a data subject request and cannot be played back.";
        let expired = "expired: This recording expired on 2026-05-31T10:00:00.000Z under the application's 30-day retention. Its session signals may still be available from logs, traces and exceptions.";
        for (token, session, words) in [
            (&of_both, "s-old", expired),
            (&of_both, "s-erased", erased),
            (&of_both, "s-never", nothing),
            (&of_a, "s-old", nothing),
            (&of_a, "s-erased", nothing),
            (&of_a, "s-never", nothing),
        ] {
            for path in ["manifest", "chunks", "views"] {
                let (status, body) = send_json(
                    &router,
                    Method::POST,
                    &format!("/telemetry/rum/session-replay/{path}"),
                    &[("authorization", token), ("tenantid", &project)],
                    Some(json!({ "sessionId": session, "tabId": "t", "chunkIndexes": [0] })),
                )
                .await?;
                assert_eq!(
                    (status, serde_json::from_str::<Value>(&body)?),
                    (StatusCode::NOT_FOUND, json!({ "message": words })),
                    "{path} of {session}"
                );
            }
        }
    }
    valkey.delete(&erased_key).await?;
    Ok(())
}

/// The access log, its oldest entry first.
async fn access_log(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(
        r#"SELECT jsonb_build_object(
                    'id', "_id", 'application', "rumApplicationId", 'session', "sessionId",
                    'user', "viewedByUserId", 'key', "viewedByApiKeyId", 'address', "ipAddress",
                    'agent', "userAgent", 'reason', "accessReason", 'incident', "linkedIncidentId",
                    'fingerprint', "linkedExceptionFingerprint")
           FROM "RumSessionReplayView" ORDER BY "createdAt""#,
    )
    .fetch_all(pool)
    .await
}

/// An incident of `project_id`.
async fn add_incident(
    pool: &PgPool,
    project_id: &str,
) -> Result<String, Box<dyn std::error::Error>> {
    let id = Uuid::new_v4().to_string();
    let mut conn = pool.acquire().await?;
    sqlx::query("SET session_replication_role = replica")
        .execute(&mut *conn)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Incident" ("_id", "version", "projectId", "title", "slug",
             "currentIncidentStateId", "incidentSeverityId")
           VALUES ($1::uuid, 1, $2::uuid, 'Checkout is down', $1, $3, $3)"#,
    )
    .bind(&id)
    .bind(project_id)
    .bind(Uuid::new_v4())
    .execute(&mut *conn)
    .await?;
    sqlx::query("RESET session_replication_role")
        .execute(&mut *conn)
        .await?;
    Ok(id)
}

/// Whatever a request says about why, its playback is in the log, or there is no playback.
#[tokio::test]
async fn a_recording_is_played_only_once_its_viewer_is_in_the_access_log() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    seed_people(&pool).await?;
    let recorded = &RECORDED[0];
    record_session(&clickhouse, recorded, recorded.session).await?;
    let own = add_incident(&pool, TEST_TENANT_ID).await?;
    let of_another_project = add_incident(&pool, &Uuid::new_v4().to_string()).await?;

    let resolver = auth_resolver(TEST_TENANT_ID);
    let router = build_live_router(clickhouse, Arc::clone(&resolver), pool.clone(), true);
    let watches = || vec![grant("ReadRumSessionReplayPayload")];
    let someone = add_user(&resolver, TEST_TENANT_ID, SOMEONE, watches())?;
    let owner = add_user(&resolver, TEST_TENANT_ID, OWNER, watches())?;
    let open = |token: &str, more: Value| {
        let mut body = json!({ "sessionId": recorded.session });
        if let (Some(body), Value::Object(more)) = (body.as_object_mut(), more) {
            body.extend(more);
        }
        let (router, token) = (router.clone(), token.to_string());
        async move { ask(&router, &token, "session-replay/manifest", body).await }
    };

    for (named, kept) in [
        (Value::Null, Value::Null),
        (json!(own), json!(own)),
        (json!(Uuid::new_v4().to_string()), Value::Null),
        (json!(of_another_project), Value::Null),
        (json!("no id"), Value::Null),
    ] {
        let more = json!({
            "linkedIncidentId": named,
            "accessReason": "Seen from an incident\0",
            "linkedExceptionFingerprint": "f".repeat(300),
        });
        let (status, body) = open(&someone, more).await?;
        assert_eq!(status, StatusCode::OK, "{named}: {body}");
        let manifest: Value = serde_json::from_str(&body)?;
        assert_eq!(manifest["tabs"].as_array().map(Vec::len), Some(1), "{body}");
        assert_eq!(
            access_log(&pool).await?.last(),
            Some(&json!({
                "id": manifest["viewId"],
                "application": recorded.app,
                "session": recorded.session,
                "user": SOMEONE,
                "key": null,
                "address": null,
                "agent": null,
                "reason": "Seen from an incident",
                "incident": kept,
                "fingerprint": "f".repeat(100),
            })),
            "{named}"
        );
    }
    let log = access_log(&pool).await?;
    assert_eq!(log.len(), 5);

    // A live session is asked for every half minute, under the entry its playback began with.
    let opened = &log[0]["id"];
    for _ in 0..2 {
        let (status, body) = open(&someone, json!({ "isRefresh": true, "viewId": opened })).await?;
        assert_eq!(status, StatusCode::OK, "{body}");
        assert_eq!(&serde_json::from_str::<Value>(&body)?["viewId"], opened);
    }
    let not_an_id = open(&someone, json!({ "isRefresh": true, "viewId": "no id" })).await?;
    assert_eq!(not_an_id.0, StatusCode::BAD_REQUEST, "{}", not_an_id.1);
    assert_eq!(access_log(&pool).await?, log);

    // It is nobody else's to go on under.
    let (status, body) = open(&owner, json!({ "isRefresh": true, "viewId": opened })).await?;
    assert_eq!(status, StatusCode::OK, "{body}");
    let log = access_log(&pool).await?;
    assert_eq!(log.len(), 6);
    assert_eq!(log[5]["user"], OWNER);
    assert_eq!(
        log[5]["id"],
        serde_json::from_str::<Value>(&body)?["viewId"]
    );

    // The database takes no entry.
    sqlx::query(
        r#"ALTER TABLE "RumSessionReplayView" ADD CONSTRAINT "full" CHECK (FALSE) NOT VALID"#,
    )
    .execute(&pool)
    .await?;
    let (status, body) = open(&someone, json!({})).await?;
    assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR, "{body}");
    for seen in ["tabs", "header", recorded.tab, recorded.user, "constraint"] {
        assert!(!body.contains(seen), "{seen}: {body}");
    }
    assert_eq!(access_log(&pool).await?, log);
    Ok(())
}

/// A stolen session or key is told from its owner by where it was used.
#[tokio::test]
async fn the_access_log_says_from_where_and_with_what_a_recording_was_watched() -> TestResult {
    let (_pg_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_ch_db, clickhouse) =
        ou_testkit::or_skip!(ou_db_ch::testing::fresh_clickhouse_tables(&TABLES).await?);
    seed_labeled_project_resources(&pool, TEST_TENANT_ID).await?;
    seed_people(&pool).await?;
    let recorded = &RECORDED[0];
    record_session(&clickhouse, recorded, recorded.session).await?;

    let resolver = auth_resolver(TEST_TENANT_ID);
    let watches = vec![grant("ReadRumSessionReplayPayload")];
    let session = add_user(&resolver, TEST_TENANT_ID, SOMEONE, watches.clone())?;
    let (key, key_id) = (Uuid::new_v4(), Uuid::new_v4().to_string());
    resolver.add_project_api_key(
        key,
        TEST_TENANT_ID,
        key_id.clone(),
        "Reports",
        UserTenantAccessPermission {
            permissions: watches,
            is_sso_sign_in_awaited: false,
        },
        false,
    );
    let key = key.to_string();
    let router = build_live_router(clickhouse, resolver, pool.clone(), true);

    let long_name = "Bröwser/1.0 (".repeat(160);
    let shown_name: String = long_name.chars().take(500).collect();
    assert!(long_name.chars().count() > 2_000);
    let peer = SocketAddr::from(([198, 51, 100, 4], 50_000));
    let user = ("authorization", session.as_str());
    for (headers, peer, user, key, address, agent) in [
        // The proxy in front of OneUptime adds the last address. Those before it are what the
        // client says.
        (
            vec![
                user,
                ("x-forwarded-for", "192.0.2.66, 203.0.113.7"),
                ("user-agent", "Browser/1.0"),
            ],
            Some(peer),
            json!(SOMEONE),
            Value::Null,
            json!("203.0.113.7"),
            json!("Browser/1.0"),
        ),
        (
            vec![user, ("user-agent", long_name.as_str())],
            Some(peer),
            json!(SOMEONE),
            Value::Null,
            json!("198.51.100.4"),
            json!(shown_name),
        ),
        (
            vec![("apikey", key.as_str()), ("x-forwarded-for", "2001:db8::7")],
            Some(peer),
            Value::Null,
            json!(key_id),
            json!("2001:db8::7"),
            Value::Null,
        ),
        // What cannot be told is left empty. The entry is written all the same.
        (
            vec![user, ("x-forwarded-for", "no address")],
            None,
            json!(SOMEONE),
            Value::Null,
            Value::Null,
            Value::Null,
        ),
    ] {
        let mut request = Request::builder()
            .method(Method::POST)
            .uri("/telemetry/rum/session-replay/manifest")
            .header("content-type", "application/json")
            .header("tenantid", TEST_TENANT_ID);
        for (name, value) in &headers {
            request = request.header(*name, value.as_bytes());
        }
        if let Some(peer) = peer {
            request = request.extension(ConnectInfo(peer));
        }
        let body = json!({ "sessionId": recorded.session }).to_string();
        let answer = router
            .clone()
            .oneshot(request.body(Body::from(body))?)
            .await?;
        assert_eq!(answer.status(), StatusCode::OK, "{address}");
        let log = access_log(&pool).await?;
        let entry = log.last().ok_or("no entry")?;
        assert_eq!(
            [
                &entry["user"],
                &entry["key"],
                &entry["address"],
                &entry["agent"]
            ],
            [&user, &key, &address, &agent]
        );
    }
    assert_eq!(access_log(&pool).await?.len(), 4);
    Ok(())
}
