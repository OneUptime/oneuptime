//! The main paths of a whole server without Valkey, one after the other, by the routes that
//! people, their systems and their probes use: the first account and its project, a page and its
//! acknowledgement, what a host says of itself, the checks of a probe, and Health. A restart
//! loses none of it.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::http::{header, StatusCode};
use axum::{Json, Router};
use chrono::Utc;
use ou_app::features::Composition;
use ou_app::identity::setup_token_from_env;
use ou_db_ch::testing::fresh_clickhouse_tables;
use parking_lot::Mutex;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::support::{get, on_a_stack_of_its_own, post_json, Services, TestResult, LIMIT};
use crate::without_valkey::{booted, monitor_steps, server, Opens, REGISTER_PROBE_KEY};

const EMAIL: &str = "ada@example.com";
const PASSWORD: &str = concat!("three-Quiet-", "otters-9");

/// What `read` finds, once it finds something.
async fn once<T>(what: &str, read: impl AsyncFn() -> TestResult<Option<T>>) -> TestResult<T> {
    let started = Instant::now();
    loop {
        if let Some(found) = read().await? {
            return Ok(found);
        }
        if started.elapsed() > LIMIT {
            return Err(format!("{what}: nothing after {LIMIT:?}").into());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// The text of a field, which the API gives an id in an object of its own.
fn text(field: &Value) -> &str {
    let plain = field.as_str().or_else(|| field["value"].as_str());
    plain.unwrap_or_default()
}

/// Where the person on call is paged: a webhook of theirs.
struct Pager {
    address: String,
    pages: Arc<Mutex<Vec<Value>>>,
}

impl Pager {
    async fn start() -> TestResult<Self> {
        let pages: Arc<Mutex<Vec<Value>>> = Arc::default();
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let address = format!("http://{}/pages", listener.local_addr()?);
        let taken = Arc::clone(&pages);
        let app = Router::new().fallback(move |Json(page): Json<Value>| {
            taken.lock().push(page);
            async { StatusCode::OK }
        });
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        Ok(Self { address, pages })
    }

    /// Waits for as many pages as there are `titles`: there are no more, and each names its own.
    async fn is_paged_about(&self, titles: &[&str]) -> TestResult {
        let pages = once("a page", async || {
            let pages = self.pages.lock();
            Ok((pages.len() >= titles.len()).then(|| pages.clone()))
        })
        .await?;
        assert_eq!(pages.len(), titles.len(), "{pages:?}");
        for (page, title) in pages.iter().zip(titles) {
            assert!(
                page.to_string().contains(title),
                "not about {title}: {page}"
            );
        }
        Ok(())
    }
}

/// The server's first person in their browser.
struct Person {
    routes: Router,
    cookie: String,
    id: String,
    project: String,
}

impl Person {
    /// Signs in at `path` with `body`: who they are, and the cookies their browser keeps.
    async fn sign_in(routes: &Router, path: &str, body: &Value) -> TestResult<(String, String)> {
        let answer = post_json(routes, path, body, &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        let cookies: Vec<&str> = answer
            .headers
            .get_all(header::SET_COOKIE)
            .iter()
            .filter_map(|cookie| cookie.to_str().ok()?.split(';').next())
            .collect();
        assert!(!cookies.is_empty(), "{path}: {}", answer.body);
        Ok((text(&answer.json()?["_id"]).to_string(), cookies.join("; ")))
    }

    /// Sets `server` up: its first account and the project of it.
    async fn set_up(server: &Composition, routes: Router) -> TestResult<Self> {
        let first_account = json!({
            "data": { "name": "Ada Lovelace", "email": EMAIL, "password": PASSWORD },
            "miscDataProps": { "setupToken": setup_token_from_env(&server.env) },
        });
        let (id, cookie) = Self::sign_in(&routes, "/api/identity/signup", &first_account).await?;
        let shop = json!({ "data": { "name": "Shop" } });
        let made = post_json(&routes, "/api/project", &shop, &[("cookie", &cookie)]).await?;
        assert_eq!(made.status, StatusCode::OK, "{}", made.body);
        Ok(Self {
            project: text(&made.json()?["_id"]).to_string(),
            routes,
            cookie,
            id,
        })
    }

    /// What the server answers to `body` at `path`.
    async fn ask(&self, path: &str, body: &Value) -> TestResult<Value> {
        let headers = [
            ("cookie", self.cookie.as_str()),
            ("tenantid", self.project.as_str()),
        ];
        let answer = post_json(&self.routes, path, body, &headers).await?;
        assert_eq!(answer.status, StatusCode::OK, "{path}: {}", answer.body);
        answer.json()
    }

    /// Makes a record of the project, with `beside` it what its form sends apart.
    async fn make(&self, records: &str, mut data: Value, beside: Value) -> TestResult<Value> {
        data["projectId"] = json!(self.project);
        let body = json!({ "data": data, "miscDataProps": beside });
        self.ask(&format!("/api/{records}"), &body).await
    }

    /// The columns of `select` of the records that `query` finds.
    async fn find(&self, records: &str, query: Value, select: Value) -> TestResult<Vec<Value>> {
        let body = json!({ "query": query, "select": select, "sort": {} });
        let path = format!("/api/{records}/get-list?skip=0&limit=50");
        let list = self.ask(&path, &body).await?;
        Ok(list["data"].as_array().cloned().unwrap_or_default())
    }

    /// The id of the first record that `query` finds.
    async fn id_of(&self, records: &str, query: Value) -> TestResult<String> {
        let found = self.find(records, query, json!({ "_id": true })).await?;
        let id = found.first().map(|record| text(&record["_id"]).to_string());
        id.ok_or_else(|| format!("no {records}").into())
    }

    /// Makes an on-call policy that pages them at `pager` at once: its id.
    async fn on_call(&self, pager: &Pager) -> TestResult<String> {
        let webhook = json!({ "name": "Pager", "webhookUrl": pager.address, "userId": self.id });
        self.make("user-webhook", webhook, json!({})).await?;
        let policy = json!({ "name": "Shop on call" });
        let policy = self.make("on-call-duty-policy", policy, json!({})).await?;
        let policy = text(&policy["_id"]).to_string();
        let level = json!({
            "name": "Ada",
            "onCallDutyPolicyId": policy,
            "order": 1,
            "escalateAfterInMinutes": 30,
        });
        let people = json!({ "users": [self.id] });
        self.make("on-call-duty-policy-escalation-rule", level, people)
            .await?;
        Ok(policy)
    }

    /// Makes the monitor `name`, of `kind`, which opens an incident with `title` when `filter`
    /// holds and pages by `policy`.
    async fn watch(
        &self,
        (name, kind): (&str, &str),
        filter: Value,
        title: &str,
        policy: &str,
    ) -> TestResult<Value> {
        let offline = json!({ "isOfflineState": true });
        let opens = Opens {
            title,
            status: &self.id_of("monitor-status", offline).await?,
            severity: &self.id_of("incident-severity", json!({})).await?,
            policies: &[policy],
        };
        let mut steps = monitor_steps(&filter, &opens);
        if kind == "Website" {
            let step = &mut steps["value"]["monitorStepsInstanceArray"][0]["value"];
            step["requestType"] = json!("GET");
            step["monitorDestination"] =
                json!({ "_type": "URL", "value": "https://shop.example.com/" });
        }
        let monitor = json!({ "name": name, "monitorType": kind, "monitorSteps": steps });
        self.make("monitor", monitor, json!({})).await
    }
}

/// Sends an alert that says `host` is down to the Incoming Request monitor `monitor`.
async fn alert(routes: &Router, monitor: &Value, host: &str) -> TestResult {
    let uri = format!(
        "/incoming-request/{}",
        text(&monitor["incomingRequestSecretKey"])
    );
    let alert = json!({ "host": host, "status": "down" });
    let answer = post_json(routes, &uri, &alert, &[]).await?;
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    Ok(())
}

/// A probe of the server's own, which takes the check of the website `monitor` and says that
/// the website does not answer.
async fn a_probe_finds_the_website_down(routes: &Router, key: &str, probe: &str) -> TestResult {
    let work = json!({ "probeId": probe, "probeKey": key, "limit": 10 });
    let listed = post_json(routes, "/probe-ingest/monitor/list", &work, &[]).await?;
    assert_eq!(listed.status, StatusCode::OK, "{}", listed.body);
    let listed = listed.json()?;
    assert_eq!(listed["count"], 1, "{listed}");
    let website = &listed["data"][0];
    let step = &website["monitorSteps"]["value"]["monitorStepsInstanceArray"][0]["value"];
    let down = json!({
        "probeId": probe,
        "probeKey": key,
        "probeMonitorResponse": {
            "monitorId": text(&website["_id"]),
            "monitorStepId": step["id"],
            "probeId": probe,
            "isOnline": false,
            "responseTimeInMs": 5,
            "responseCode": 0,
            "failureCause": "connect ECONNREFUSED",
            "monitoredAt": Utc::now().to_rfc3339(),
        },
    });
    let taken = post_json(routes, "/probe-ingest/probe/response/ingest", &down, &[]).await?;
    assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
    let again = post_json(routes, "/probe-ingest/monitor/list", &work, &[]).await?;
    assert_eq!(again.json()?["count"], 0, "handed out once: {}", again.body);
    Ok(())
}

#[test]
fn a_server_without_valkey_does_all_that_people_rely_on() -> TestResult {
    std::env::set_var("PRIVATE_NETWORK_WEBHOOK_ALLOWLIST", "127.0.0.1");
    on_a_stack_of_its_own(|| async {
        let Some(services) = Services::start().await? else {
            return Ok(());
        };
        let tables = ["MetricItemV3", "MonitorLogV4"];
        let Some((clickhouse, _)) = fresh_clickhouse_tables(&tables).await? else {
            return Ok(());
        };
        ou_app::record_this_process();
        let first = server(&services, clickhouse.database(), "all").await?;
        let running = booted(&first).await?;
        let mut ada = Person::set_up(&first, running.router()).await?;
        let pager = Pager::start().await?;
        let policy = ada.on_call(&pager).await?;

        // An alert opens an incident and pages whoever is on call, and stops once they have it.
        let says_down =
            json!({ "checkOn": "Request Body", "filterType": "Contains", "value": "down" });
        let title = "{{requestBody.host}} is down";
        let of_web = ("Alerts of the web servers", "Incoming Request");
        let web = ada.watch(of_web, says_down.clone(), title, &policy).await?;
        let of_orders = ("Alerts of the orders", "Incoming Request");
        let orders = ada.watch(of_orders, says_down, title, &policy).await?;
        alert(&ada.routes, &web, "web-1").await?;
        pager.is_paged_about(&["web-1 is down"]).await?;
        let incident = ada
            .id_of("incident", json!({ "title": "web-1 is down" }))
            .await?;
        let acknowledged = ada
            .id_of("incident-state", json!({ "isAcknowledgedState": true }))
            .await?;
        let acknowledge = json!({ "incidentId": incident, "incidentStateId": acknowledged });
        ada.make("incident-state-timeline", acknowledge, json!({}))
            .await?;
        once("the end of the run", async || {
            let of_the_incident = json!({ "triggeredByIncidentId": incident });
            let runs = ada
                .find(
                    "on-call-duty-policy-execution-log",
                    of_the_incident,
                    json!({ "status": true }),
                )
                .await?;
            let ended = matches!(runs.as_slice(), [run] if run["status"] == "Execution Completed");
            Ok(ended.then_some(()))
        })
        .await?;

        // A host says how full its memory is.
        let key = json!({ "name": "Agents", "keyType": "Server" });
        let key = ada.make("telemetry-ingestion-key", key, json!({})).await?;
        let now = Utc::now().timestamp_nanos_opt().ok_or("no time")?;
        let metrics = json!({ "resourceMetrics": [{
            "resource": { "attributes": [
                { "key": "host.name", "value": { "stringValue": "web-1" } },
                { "key": "os.type", "value": { "stringValue": "linux" } },
            ] },
            "scopeMetrics": [{ "metrics": [{
                "name": "system.memory.utilization",
                "unit": "1",
                "gauge": { "dataPoints": [{
                    "timeUnixNano": now.to_string(),
                    "asDouble": 0.5,
                    "attributes": [{ "key": "state", "value": { "stringValue": "used" } }],
                }] },
            }] }],
        }] });
        let token = [("x-oneuptime-token", text(&key["secretKey"]))];
        let taken = post_json(&ada.routes, "/otlp/v1/metrics", &metrics, &token).await?;
        assert_eq!(taken.status, StatusCode::OK, "{}", taken.body);
        let memory = async |person: &Person| -> TestResult<Option<f64>> {
            let columns = json!({ "hostIdentifier": true, "latestMemoryPercent": true });
            let hosts = person.find("host", json!({}), columns).await?;
            let host = hosts.iter().find(|host| host["hostIdentifier"] == "web-1");
            let percent = host.map(|host| &host["latestMemoryPercent"]);
            Ok(percent.and_then(|read| read.as_f64().or_else(|| read.as_str()?.parse().ok())))
        };
        let read = once("the host's readings", async || memory(&ada).await).await?;
        assert!((read - 50.0).abs() < 0.01, "{read}");

        // A probe checks a website, and pages when it does not answer.
        let probe_key = Uuid::new_v4().to_string();
        let registration = json!({
            "registerProbeKey": REGISTER_PROBE_KEY,
            "probeKey": probe_key,
            "probeName": "Probe 1",
        });
        let registered =
            post_json(&ada.routes, "/probe-ingest/register", &registration, &[]).await?;
        let probe = text(&registered.json()?["_id"]).to_string();
        let is_offline = json!({ "checkOn": "Is Online", "filterType": "False" });
        let of_the_shop = ("The shop", "Website");
        ada.watch(of_the_shop, is_offline, "The shop is down", &policy)
            .await?;
        a_probe_finds_the_website_down(&ada.routes, &probe_key, &probe).await?;
        let so_far = ["web-1 is down", "The shop is down"];
        pager.is_paged_about(&so_far).await?;

        // Health finds no page that failed, and has nothing to say of a Valkey.
        let health = get(&ada.routes, "/api/admin/health", &[("cookie", &ada.cookie)]).await?;
        assert_eq!(health.status, StatusCode::OK, "{}", health.body);
        let health = health.json()?;
        let found = health["findings"].to_string();
        assert!(!found.contains("on-call-pages-failing"), "{found}");
        let unchecked = health["unchecked"].to_string();
        assert!(!unchecked.contains("Valkey"), "{unchecked}");

        // The next server knows all of it, and pages for what comes now and nothing else.
        first.gate.begin_shutdown();
        running.drain_background_tasks(Duration::from_secs(5)).await;
        drop(first);
        let next = server(&services, clickhouse.database(), "all").await?;
        let running = booted(&next).await?;
        ada.routes = running.router();
        let states = json!({ "title": true, "currentIncidentStateId": true });
        let incidents = ada.find("incident", json!({}), states).await?;
        assert_eq!(incidents.len(), 2, "{incidents:?}");
        let of_web = incidents
            .iter()
            .find(|open| open["title"] == "web-1 is down");
        let state = of_web.map(|open| text(&open["currentIncidentStateId"]));
        assert_eq!(state, Some(acknowledged.as_str()));
        assert_eq!(memory(&ada).await?, Some(read));
        alert(&ada.routes, &orders, "orders").await?;
        let all = ["web-1 is down", "The shop is down", "orders is down"];
        pager.is_paged_about(&all).await?;
        let again = json!({ "data": { "email": EMAIL, "password": PASSWORD } });
        let (id, _) = Person::sign_in(&ada.routes, "/api/identity/login", &again).await?;
        assert_eq!(id, ada.id);
        next.gate.begin_shutdown();
        running.drain_background_tasks(Duration::from_secs(5)).await;
        Ok(())
    })
}
