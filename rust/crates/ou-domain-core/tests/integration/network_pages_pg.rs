//! What the network pages of the Dashboard are answered, field by field as Node answered them:
//! `network_pages.json` holds Node's answers about the project of `network_pages.sql`, but for
//! `ap-silent`: nobody polls it, so it has no status. Node counted it among the devices down. And
//! Node did not say which sites are offline, and how many units are degraded and offline:
//! `isOffline`, `degradedUnits` and `offlineUnits` are this server's own (#22003). So is what it
//! says of the monitors at the sites, and of the devices of a site on the map (#22009).

use axum::body::Body;
use axum::http::{Method, Request};
use axum::Router;
use http_body_util::BodyExt;
use ou_base_api::{InMemoryAuthResolver, ProjectAuthState, UserSessionClaims, HEADER_PROJECT_ID};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    PgService, PgServiceConfig, PlanType, RecordingAuditEmitter, SqlxPgExecutor,
    UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_core::pg_store::PgCoreStore;
use ou_domain_core::{build_router, CoreDomainConfig, CoreDomainState, CoreStore};
use ou_security::rate_limit::ManualClock;
use ou_testkit::or_skip;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::sync::Arc;
use tower::ServiceExt;
use uuid::Uuid;

pub(super) type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

pub(super) const PROJECT: &str = "10000000-0000-4000-8000-000000000001";
pub(super) const OWNER: &str = "11000000-0000-4000-8000-000000000001";
/// Noon of 1 December 2026, when the pages of the fixture were asked.
pub(super) const ASKED_AT_MS: u64 = 1_796_126_400_000;

/// One page Node was asked, and what it answered.
#[derive(Deserialize)]
struct Page {
    route: String,
    body: Value,
    status: u16,
    answer: Value,
}

/// A server that asks `pool`, at the time of the fixture, and its project's owner.
pub(super) fn server(pool: &PgPool) -> TestResult<(Router, String)> {
    let people = nobody_yet();
    let token = sign_in(&people, OWNER, &["ProjectOwner"])?;
    Ok((server_for(pool, people, None), token))
}

/// Who may sign in to the project: nobody yet.
pub(super) fn nobody_yet() -> Arc<InMemoryAuthResolver> {
    let resolver = Arc::new(InMemoryAuthResolver::new("network-pages-secret"));
    resolver.add_project(ProjectAuthState {
        project_id: PROJECT.to_string(),
        is_blocked: false,
        current_plan: Some(PlanType::Enterprise),
        is_subscription_unpaid: false,
        requires_sso: false,
    });
    resolver
}

/// Signs a person in who may do in the project what `permissions` say.
pub(super) fn sign_in(
    people: &InMemoryAuthResolver,
    person: &str,
    permissions: &[&str],
) -> TestResult<String> {
    let permissions = permissions.iter().map(|it| UserPermission::allow(*it));
    sign_in_holding(people, person, permissions.collect())
}

/// Signs a person in who holds `permissions` in the project.
pub(super) fn sign_in_holding(
    people: &InMemoryAuthResolver,
    person: &str,
    permissions: Vec<UserPermission>,
) -> TestResult<String> {
    people.set_user_global_permissions(
        person,
        UserGlobalAccessPermission {
            project_ids: vec![PROJECT.to_string()],
            global_permissions: vec!["CurrentUser".to_string()],
        },
    );
    people.set_user_tenant_permissions(
        person,
        PROJECT,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    Ok(people.sign_user_jwt(&UserSessionClaims {
        user_id: person.to_string(),
        is_master_admin: false,
        session_id: None,
        exp: None,
    })?)
}

/// A server for `people` that asks `pool`, at the time of the fixture.
pub(super) fn server_for(
    pool: &PgPool,
    people: Arc<InMemoryAuthResolver>,
    records: Option<Arc<PgService>>,
) -> Router {
    let store = Arc::new(PgCoreStore::new(pool.clone())) as Arc<dyn CoreStore>;
    let mut state =
        CoreDomainState::with_in_memory_providers(CoreDomainConfig::default(), people, store);
    state.records = records;
    state.set_clock(Arc::new(ManualClock::new(ASKED_AT_MS)));
    build_router(Arc::new(state))
}

/// What the person of `token` is answered to `body`, posted to `route`.
pub(super) async fn ask(
    app: &Router,
    token: &str,
    route: &str,
    body: &Value,
) -> TestResult<(u16, Value)> {
    send(app, token, (Method::POST, route), body.to_string()).await
}

/// What `route` shows the person of `token`.
pub(super) async fn read(app: &Router, token: &str, route: &str) -> TestResult<(u16, Value)> {
    send(app, token, (Method::GET, route), String::new()).await
}

async fn send(
    app: &Router,
    token: &str,
    (method, route): (Method, &str),
    body: String,
) -> TestResult<(u16, Value)> {
    let request = Request::builder()
        .method(method)
        .uri(format!("/api{route}"))
        .header("cookie", format!("user-token={token}"))
        .header(HEADER_PROJECT_ID, PROJECT)
        .header("content-type", "application/json")
        .body(Body::from(body))?;
    let response = app.clone().oneshot(request).await?;
    let status = response.status().as_u16();
    let bytes = response.into_body().collect().await?.to_bytes();
    Ok((status, serde_json::from_slice(&bytes)?))
}

/// What Node answered, but for what a device's row on its map does not hold: Node says `null`
/// there, and the page, which asks for `undefined`, then shows "0 up / 0 down" of a device whose
/// ports nobody read. Here it is left out.
fn expected(page: &Page) -> Value {
    if page.route == "/network-device/topology" {
        without_nulls(&page.answer)
    } else {
        page.answer.clone()
    }
}

fn without_nulls(value: &Value) -> Value {
    match value {
        Value::Array(items) => items.iter().map(without_nulls).collect(),
        Value::Object(fields) => fields
            .iter()
            .filter(|(_, value)| !value.is_null())
            .map(|(name, value)| (name.clone(), without_nulls(value)))
            .collect(),
        other => other.clone(),
    }
}

#[tokio::test]
async fn the_network_pages_are_answered_as_node_answers_them() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(&pool)
        .await?;
    let (app, token) = server(&pool)?;
    assert_answered_as_node_does(&app, &token, include_str!("../fixtures/network_pages.json")).await
}

/// How long each monitor took to answer each probe: a page of the network that is about monitors
/// alone, which the Network roles do not read.
const LATENCY_MATRIX: &str = "/network-device/latency-matrix";

/// Which pages of the network each of `who` is refused, by what they hold, and why; `None` when no
/// PostgreSQL is configured for tests. The page about monitors alone is refused to all of them,
/// and is not among these.
async fn pages_refused_to(
    who: Vec<(&str, Vec<UserPermission>)>,
) -> TestResult<Option<Vec<String>>> {
    let Some((_db, pool)) = fresh_pool().await? else {
        return Ok(None);
    };
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(&pool)
        .await?;
    let people = nobody_yet();
    let mut signed_in = Vec::new();
    for (number, (name, permissions)) in who.into_iter().enumerate() {
        let person = format!("12000000-0000-4000-8000-{number:012}");
        signed_in.push((name, sign_in_holding(&people, &person, permissions)?));
    }
    let app = server_for(&pool, people, None);
    let pages: Vec<Page> = serde_json::from_str(include_str!("../fixtures/network_pages.json"))?;
    let mut refused = Vec::new();
    for (name, token) in &signed_in {
        for page in &pages {
            let (status, answer) = ask(&app, token, &page.route, &page.body).await?;
            let message = answer["message"].as_str().unwrap_or_default();
            if page.route == LATENCY_MATRIX {
                assert!(
                    message.starts_with("You do not have permission to read monitors."),
                    "{answer}"
                );
            } else if status != page.status {
                let (route, body) = (&page.route, &page.body);
                refused.push(format!("{name}: {route} {body}: {status} {message}"));
            }
        }
    }
    Ok(Some(refused))
}

/// What a team puts into a role of its own that reads the network: the permissions of Network's
/// that its pages ask for, and none of another product.
const READS_THE_NETWORK: [&str; 9] = [
    "ReadNetworkDevice",
    "ReadNetworkDeviceLink",
    "ReadNetworkDeviceLinkRule",
    "ReadNetworkDeviceRole",
    "ReadNetworkEndpoint",
    "ReadNetworkSite",
    "ReadNetworkSiteLink",
    "ReadNetworkSiteStatusTimeline",
    "ReadNetworkTopologySuppression",
];

/// A Network role reads the network and nothing else of the project (#22103), and so does a role
/// of a team's own made of Network's permissions (#22213). Each opens every page all the same: the
/// status a device or a site is in is read with it, and the monitors at a site are left out for
/// who may not read them.
#[tokio::test]
async fn whoever_reads_the_network_alone_opens_every_network_page() -> TestResult {
    let holding = |permissions: &[&str]| {
        let permissions = permissions.iter().map(|it| UserPermission::allow(*it));
        permissions.collect::<Vec<_>>()
    };
    let who = vec![
        ("Network Viewer", holding(&["NetworkViewer"])),
        ("Network Member", holding(&["NetworkMember"])),
        ("Network Admin", holding(&["NetworkAdmin"])),
        ("a role of the team's own", holding(&READS_THE_NETWORK)),
    ];
    let refused = or_skip!(pages_refused_to(who).await?);
    assert!(refused.is_empty(), "{}", refused.join("\n"));
    Ok(())
}

/// A team that blocks a role for monitors takes nothing of the network away, and one that blocks
/// reading the monitor statuses still does: the pages that say what status something is in are
/// refused, and say why.
#[tokio::test]
async fn a_block_on_the_statuses_is_obeyed_and_one_on_monitors_is_not_theirs() -> TestResult {
    let blocked = |permission: &str| {
        vec![
            UserPermission::allow("NetworkViewer"),
            UserPermission::block(permission),
        ]
    };
    let no_monitors = vec![("no monitors", blocked("MonitorViewer"))];
    let refused = or_skip!(pages_refused_to(no_monitors).await?);
    assert!(refused.is_empty(), "{}", refused.join("\n"));

    let no_statuses = vec![("no statuses", blocked("ReadProjectMonitorStatus"))];
    let refused = or_skip!(pages_refused_to(no_statuses).await?);
    assert!(!refused.is_empty());
    let reason = "You are not authorized to read Monitor Status because Read Monitor Status is in your team's permission block list.";
    for page in &refused {
        assert!(page.ends_with(reason), "{page}");
    }
    Ok(())
}

/// The empty sites somebody deletes at once are each in the audit log, with what they were, as one
/// deleted on its own page is. One that is kept is in none.
#[tokio::test]
async fn each_empty_site_deleted_at_once_is_in_the_audit_log() -> TestResult {
    let (_db, pool) = or_skip!(fresh_pool().await?);
    sqlx::raw_sql(include_str!("../fixtures/network_pages.sql"))
        .execute(&pool)
        .await?;
    let [closed, sold, campus, annex] = [1, 2, 3, 4].map(Uuid::from_u128);
    for (site, name, above) in [
        (closed, "Closed store", None),
        (sold, "Sold store", None),
        (campus, "Campus", None),
        (annex, "Annex", Some(campus)),
    ] {
        sqlx::query(
            r#"INSERT INTO "NetworkSite" ("_id", "version", "projectId", "name", "slug", "parentSiteId")
               VALUES ($1, 1, $2, $3, $1::text, $4)"#,
        )
        .bind(site)
        .bind(Uuid::parse_str(PROJECT)?)
        .bind(name)
        .bind(above)
        .execute(&pool)
        .await?;
    }
    let told = Arc::new(RecordingAuditEmitter::default());
    let config = PgServiceConfig {
        audit_emitter: Some(told.clone()),
        ..PgServiceConfig::default()
    };
    let records = PgService::new(Arc::new(SqlxPgExecutor::new(pool.clone(), None)), config);
    let people = nobody_yet();
    let token = sign_in(&people, OWNER, &["NetworkMember"])?;
    let app = server_for(&pool, people, Some(Arc::new(records)));

    // The campus has a site below it.
    let asked = json!({ "siteIds": [closed, campus, sold] });
    let route = "/network-site/delete-empty-sites";
    let answer = ask(&app, &token, route, &asked).await?;
    assert_eq!(answer, (200, json!({ "deletedCount": 2, "keptCount": 1 })));
    let mut deleted: Vec<_> = told
        .deletes()
        .into_iter()
        .map(|(entry, was)| {
            assert_eq!(entry.table_name, "NetworkSite");
            assert_eq!(entry.tenant_id.as_deref(), Some(PROJECT));
            assert_eq!(entry.user_id.as_deref(), Some(OWNER));
            (entry.record_id, was["name"].clone())
        })
        .collect();
    deleted.sort_by(|one, other| one.0.cmp(&other.0));
    assert_eq!(
        deleted,
        [
            (closed.to_string(), json!("Closed store")),
            (sold.to_string(), json!("Sold store")),
        ]
    );
    // Asked again, nothing goes and nothing is told.
    let answer = ask(&app, &token, route, &asked).await?;
    assert_eq!(answer, (200, json!({ "deletedCount": 0, "keptCount": 3 })));
    assert_eq!(told.events().len(), 2);
    Ok(())
}

/// Asks `app` for the `pages` of a fixture, one after the other.
pub(super) async fn assert_answered_as_node_does(
    app: &Router,
    token: &str,
    pages: &str,
) -> TestResult {
    let pages: Vec<Page> = serde_json::from_str(pages)?;
    let mut wrong = Vec::new();
    for page in &pages {
        let (status, answer) = ask(app, token, &page.route, &page.body).await?;
        let expected = expected(page);
        if status != page.status || answer != expected {
            wrong.push(format!(
                "{} {}\n  here: {status} {answer}\n  Node: {} {expected}",
                page.route, page.body, page.status
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
