//! What a status page's readers share (#17109): the page is read once for all who open it within
//! some seconds, without the rows nobody asked for, and what it stops showing is gone from the next
//! answer of every server.

use crate::common::contents::{iso, new_id};
use crate::common::{self, send, send_json, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{Duration, Utc};
use futures::future::join_all;
use ou_cache::generations::connect_pubsub_subscriber;
use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    find_table, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, SqlxPgExecutor,
};
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, PlatformStore,
};
use ou_domain_platform::status_page_content::{announce_writes, StatusPageGenerations};
use ou_domain_platform::testing::TwinStore;
use parking_lot::Mutex;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::fmt;
use std::sync::Arc;
use tracing::field::{Field, Visit};
use tracing_subscriber::layer::{Context, SubscriberExt};
use tracing_subscriber::Layer;
use uuid::Uuid;

/// The statements that read or wrote a table so far, as sqlx tells of each.
#[derive(Clone, Default)]
struct Statements(Arc<Mutex<Vec<String>>>);

struct Text(String);

impl Visit for Text {
    fn record_debug(&mut self, _: &Field, value: &dyn fmt::Debug) {
        self.0.push_str(&format!("{value:?}"));
    }

    fn record_str(&mut self, _: &Field, value: &str) {
        self.0.push_str(value);
    }
}

impl<S: tracing::Subscriber> Layer<S> for Statements {
    fn on_event(&self, event: &tracing::Event<'_>, _: Context<'_, S>) {
        if event.metadata().target() == "sqlx::query" {
            let mut text = Text(String::new());
            event.record(&mut text);
            if text.0.contains(" \"") {
                self.0.lock().push(text.0);
            }
        }
    }
}

impl Statements {
    /// How many there were since this was last asked, and how many of them name `table`.
    fn since(&self, table: &str) -> (usize, usize) {
        let statements = std::mem::take(&mut *self.0.lock());
        let table = format!("\"{table}\"");
        let of_table = statements.iter().filter(|text| text.contains(&table));
        (statements.len(), of_table.count())
    }
}

/// A server beside others over one database and one cache: its platform, and the service its
/// records are written through.
struct Server {
    router: Router,
    service: PgService,
}

impl Server {
    fn over(
        store: &Arc<TwinStore>,
        pool: &PgPool,
        cache: &Arc<LocalCacheBackend>,
    ) -> TestResult<Self> {
        let pages = Arc::new(StatusPageGenerations::new(
            Arc::clone(cache) as _,
            Some(Arc::clone(cache) as _),
        ));
        let mut hooks = PgHookRegistry::new();
        announce_writes(&mut hooks, &pages)?;
        let service = PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig {
                hooks,
                ..PgServiceConfig::default()
            },
        );
        let state = PlatformDomainState::with_components(
            PlatformConfig::default(),
            Arc::clone(store) as Arc<dyn PlatformStore>,
            Arc::new(InMemoryDataSourceExecutor::default()),
            Arc::new(InMemoryOAuthProvider),
            Arc::new(InMemoryHealthProbe::default()),
        )
        .with_shared_status_page_reads(pages);
        Ok(Self {
            router: common::router(Arc::new(state)),
            service,
        })
    }

    async fn get(&self, uri: &str) -> TestResult<HttpResponse> {
        let answer = send(&self.router, Method::GET, uri, &[], None).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.text()?);
        Ok(answer)
    }

    async fn post(&self, uri: &str, body: &Value) -> TestResult<HttpResponse> {
        let answer = send_json(&self.router, Method::POST, uri, &[], body).await?;
        assert_eq!(answer.status, StatusCode::OK, "{uri}: {}", answer.text()?);
        Ok(answer)
    }
}

/// A public page of a project, with one monitor on it.
struct Page {
    store: Arc<TwinStore>,
    pool: PgPool,
    project: String,
    page: String,
    monitor: String,
    status: String,
    resource: String,
}

impl Page {
    async fn new(pool: &PgPool) -> TestResult<Self> {
        let page = Self {
            store: TwinStore::over(pool.clone(), &PlatformConfig::default()),
            pool: pool.clone(),
            project: new_id(),
            page: new_id(),
            monitor: new_id(),
            status: new_id(),
            resource: new_id(),
        };
        for (table, row) in [
            (
                "MonitorStatus",
                json!({
                    "_id": page.status, "name": "Operational", "color": "#2ab57d", "priority": 1,
                    "isOperationalState": true,
                }),
            ),
            (
                "Monitor",
                json!({
                    "_id": page.monitor, "name": "API", "monitorType": "Manual",
                    "currentMonitorStatusId": page.status,
                }),
            ),
            (
                "StatusPage",
                json!({ "_id": page.page, "name": "Acme Status", "isPublicStatusPage": true }),
            ),
            (
                "StatusPageResource",
                json!({
                    "_id": page.resource, "statusPageId": page.page, "monitorId": page.monitor,
                    "displayName": "API", "order": 1, "showUptimePercent": true,
                    "showStatusHistoryChart": true,
                }),
            ),
        ] {
            page.seed(table, row).await?;
        }
        Ok(page)
    }

    async fn seed(&self, table: &str, mut row: Value) -> TestResult {
        row["projectId"] = json!(self.project);
        Ok(self.store.seed_row(table, row).await?)
    }

    fn server(&self, cache: &Arc<LocalCacheBackend>) -> TestResult<Server> {
        Server::over(&self.store, &self.pool, cache)
    }

    fn uri(&self, part: &str) -> String {
        format!("/api/status-page/{part}/{}", self.page)
    }

    /// The titles of the incidents and announcements and the names of the resources that `server`
    /// shows on the page. Its summary tells of the same incidents and resources.
    async fn shown(&self, server: &Server) -> TestResult<Vec<String>> {
        let overview = server.get(&self.uri("overview")).await?.json()?;
        let summary = server.get(&self.uri("summary")).await?.json()?;
        let texts = |list: &Value, name: &str| -> Vec<String> {
            let texts = (list.as_array().into_iter().flatten())
                .filter_map(|entry| entry[name].as_str().map(str::to_owned));
            texts.collect()
        };
        let mut shown = texts(&overview["activeIncidents"], "title");
        shown.extend(texts(&overview["statusPageResources"], "displayName"));
        let mut in_brief = texts(&summary["activeIncidents"], "title");
        in_brief.extend(texts(&summary["resources"], "name"));
        assert_eq!(shown, in_brief);
        shown.extend(texts(&overview["activeAnnouncements"], "title"));
        shown.sort();
        Ok(shown)
    }
}

/// `monitorStatusTimelines=false` leaves the rows of the timeline out of the answer, and out of
/// what is read of the database. A page whose monitor changed its status 5,000 times is a fiftieth
/// of the size then.
#[tokio::test]
async fn a_reader_who_wants_no_timeline_rows_gets_none_and_none_are_read() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let statements = Statements::default();
    let _told =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(statements.clone()));
    let page = Page::new(&pool).await?;
    sqlx::query(
        r#"INSERT INTO "MonitorStatusTimeline"
             ("_id", "version", "projectId", "monitorId", "monitorStatusId", "startsAt", "endsAt",
              "createdAt", "updatedAt")
           SELECT gen_random_uuid(), 1, $1::uuid, $2::uuid, $3::uuid,
                  now() - n * interval '10 minutes', now() - (n - 1) * interval '10 minutes',
                  now(), now()
           FROM generate_series(1, 5000) n"#,
    )
    .bind(&page.project)
    .bind(&page.monitor)
    .bind(&page.status)
    .execute(&pool)
    .await?;
    let uri = page.uri("overview");
    let (without, with) = (json!({ "monitorStatusTimelines": false }), json!({}));
    let mut sizes = Vec::new();
    for (query, body, has_rows) in [
        ("?monitorStatusTimelines=false", None, false),
        ("?monitorStatusTimelines=%20False", None, false),
        ("", Some(&without), false),
        ("?monitorStatusTimelines=true", Some(&without), false),
        ("", None, true),
        ("?monitorStatusTimelines=", None, true),
        ("", Some(&with), true),
        ("?monitorStatusTimelines=false", Some(&with), false),
    ] {
        // A server nobody asked before, so that each answer is read of the database.
        let server = page.server(&Arc::new(LocalCacheBackend::new(100)))?;
        let uri = format!("{uri}{query}");
        statements.since("");
        let answer = match body {
            Some(body) => server.post(&uri, body).await?,
            None => server.get(&uri).await?,
        };
        let (_, reads) = statements.since("MonitorStatusTimeline");
        // The history of the uptime is worked out from them too, in one statement.
        assert_eq!(reads, if has_rows { 2 } else { 1 }, "{uri} {body:?}");
        let overview = answer.json()?;
        assert_eq!(
            overview["uptimeDailyAggregate"]["monitors"][0]["monitorId"],
            json!(page.monitor),
            "{uri} {body:?}"
        );
        let rows = overview.get("monitorStatusTimelines");
        assert_eq!(rows.is_some(), has_rows, "{uri} {body:?}");
        if let Some(rows) = rows {
            let rows = rows.as_array().ok_or("rows")?;
            assert_eq!(rows.len(), 5000);
            // Newest first, as the docs say.
            let starts = |row: &Value| row["startsAt"]["value"].as_str().map(str::to_owned);
            assert!(starts(&rows[0]) > starts(&rows[1]), "{:?}", &rows[..2]);
        }
        sizes.push((has_rows, answer.body.len()));
    }
    for (has_rows, size) in &sizes {
        assert_eq!(*size > 1_000_000, *has_rows, "{sizes:?}");
        assert_eq!(*size < 100_000, !has_rows, "{sizes:?}");
    }
    Ok(())
}

/// Fifty readers of the overview and fifty of its summary at once cost one read of the page, and
/// for each reader what tells whether the page is theirs to read.
#[tokio::test]
async fn all_who_open_a_page_at_once_share_one_read_of_it() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let statements = Statements::default();
    let _told =
        tracing::subscriber::set_default(tracing_subscriber::registry().with(statements.clone()));
    let page = Page::new(&pool).await?;
    page.store
        .seed_status_page_badge(&page.page, Some("badge-token"))
        .await?;
    let (overview, summary) = (page.uri("overview"), page.uri("summary"));
    let badge = format!("{}?token=badge-token", page.uri("badge"));

    // What the first reader of a server costs, and what the next one does.
    let server = page.server(&Arc::new(LocalCacheBackend::new(100)))?;
    statements.since("");
    let first_answer = server.get(&overview).await?;
    let (first, _) = statements.since("");
    let next_answer = server.get(&overview).await?;
    let (next, _) = statements.since("");
    assert_eq!(first_answer.body, next_answer.body);
    assert_eq!(first_answer.header("etag"), next_answer.header("etag"));
    server.get(&summary).await?;
    assert_eq!(statements.since("").0, next);
    server.get(&badge).await?;
    assert_eq!(statements.since("StatusPageResource").1, 0);
    assert!(next <= 3 && first > 10 * next, "{first} and then {next}");

    let server = page.server(&Arc::new(LocalCacheBackend::new(100)))?;
    let uris: Vec<&str> = [overview.as_str(), summary.as_str()].repeat(50);
    let answers = join_all(uris.iter().map(|uri| server.get(uri))).await;
    let answers = answers.into_iter().collect::<TestResult<Vec<_>>>()?;
    assert_eq!(statements.since("").0, first + 99 * next);
    for pair in answers.chunks(2) {
        assert!(pair[0].body == answers[0].body && pair[1].body == answers[1].body);
    }

    // A reader in another zone has the days of the history cut again, and nothing else read.
    let elsewhere = server
        .get(&format!("{overview}?timezone=Asia/Tokyo"))
        .await?;
    assert_eq!(
        elsewhere.json()?["uptimeDailyAggregate"]["timezone"],
        json!("Asia/Tokyo")
    );
    assert_eq!(statements.since("MonitorStatusTimeline"), (next + 2, 2));
    Ok(())
}

/// A write that can take something off a page, through a server's database service.
enum Write {
    Change(&'static str, String, Value),
    Delete(&'static str, String),
}

impl Server {
    async fn write(&self, project: &str, write: &Write) -> TestResult {
        let props = InteractionProps {
            tenant_id: Some(project.to_owned()),
            ..InteractionProps::root()
        };
        let written = match write {
            Write::Change(table, id, columns) => {
                let table = find_table(table).ok_or(*table)?;
                let columns = columns.as_object().cloned().unwrap_or_default();
                let id = Uuid::parse_str(id)?;
                (self
                    .service
                    .update_one_by_id(table, id, columns, None, &props))
                .await?
            }
            Write::Delete(table, id) => {
                let table = find_table(table).ok_or(*table)?;
                let id = Uuid::parse_str(id)?;
                (self.service.delete_one_by_id(table, id, false, &props)).await?
            }
        };
        assert_eq!(written, 1);
        Ok(())
    }
}

/// What is made private, hidden, taken off the page or deleted, and what the page is set not to
/// show, is in no answer after the write: neither of the server that wrote it nor of another one,
/// which hears of it. A change that hides nothing is shown once what is kept is old.
#[tokio::test]
async fn what_a_page_stops_showing_is_gone_from_the_next_answer_of_every_server() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let page = Page::new(&pool).await?;
    let (unresolved, severity) = (new_id(), new_id());
    page.seed(
        "IncidentState",
        json!({
            "_id": unresolved, "name": "Identified", "color": "#ff0000", "order": 1,
            "isCreatedState": true,
        }),
    )
    .await?;
    page.seed(
        "IncidentSeverity",
        json!({ "_id": severity, "name": "Critical", "color": "#ff0000", "order": 1 }),
    )
    .await?;
    let titles = [
        "Checkout fails",
        "Exports are late",
        "Logins are slow",
        "Search is down",
        "Uploads fail",
    ];
    let mut incidents = Vec::new();
    for title in titles {
        let incident = new_id();
        page.seed(
            "Incident",
            json!({
                "_id": incident, "title": title, "description": "", "isVisibleOnStatusPage": true,
                "currentIncidentStateId": unresolved, "incidentSeverityId": severity,
                "declaredAt": iso(Utc::now() - Duration::hours(1)),
            }),
        )
        .await?;
        page.store
            .seed_row(
                "IncidentMonitor",
                json!({ "incidentId": incident, "monitorId": page.monitor }),
            )
            .await?;
        incidents.push(incident);
    }
    let announcement = new_id();
    page.seed(
        "StatusPageAnnouncement",
        json!({
            "_id": announcement, "title": "We are moving", "description": "",
            "showAnnouncementAt": iso(Utc::now() - Duration::hours(1)),
        }),
    )
    .await?;
    page.store
        .seed_row(
            "AnnouncementStatusPage",
            json!({ "announcementId": announcement, "statusPageId": page.page }),
        )
        .await?;

    let cache = Arc::new(LocalCacheBackend::new(100));
    let servers = [page.server(&cache)?, page.server(&cache)?];
    connect_pubsub_subscriber(cache).await?;
    let mut shown: Vec<&str> = titles.to_vec();
    shown.extend(["API", "We are moving"]);
    shown.sort_unstable();
    for server in &servers {
        assert_eq!(page.shown(server).await?, shown);
    }
    // Shown a little later, as every change that hides nothing.
    let renamed = json!({ "title": "Checkout is back" });
    let rename = Write::Change("Incident", incidents[0].clone(), renamed);
    servers[0].write(&page.project, &rename).await?;
    for server in &servers {
        assert_eq!(page.shown(server).await?, shown);
    }

    let incident =
        |at: usize, columns: Value| Write::Change("Incident", incidents[at].clone(), columns);
    for (at, (write, gone)) in [
        (
            incident(1, json!({ "isPrivate": true })),
            "Exports are late",
        ),
        (
            incident(2, json!({ "isVisibleOnStatusPage": false })),
            "Logins are slow",
        ),
        (incident(3, json!({ "monitors": [] })), "Search is down"),
        (
            Write::Delete("Incident", incidents[4].clone()),
            "Uploads fail",
        ),
        (
            Write::Delete("StatusPageAnnouncement", announcement.clone()),
            "We are moving",
        ),
        (
            Write::Change(
                "StatusPage",
                page.page.clone(),
                json!({ "showIncidentsOnStatusPage": false }),
            ),
            "Checkout is back",
        ),
        (
            Write::Delete("StatusPageResource", page.resource.clone()),
            "API",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let (writer, other) = (&servers[at % 2], &servers[(at + 1) % 2]);
        shown = (shown.into_iter())
            .map(|title| match title {
                "Checkout fails" => "Checkout is back",
                title => title,
            })
            .filter(|title| *title != gone)
            .collect();
        shown.sort_unstable();
        writer.write(&page.project, &write).await?;
        assert_eq!(page.shown(writer).await?, shown, "{gone}");
        // The other server has the news as soon as the cache they share passes it on.
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(
            page.shown(other).await?,
            shown,
            "{gone}, on the other server"
        );
    }
    assert_eq!(shown, Vec::<&str>::new());
    Ok(())
}
