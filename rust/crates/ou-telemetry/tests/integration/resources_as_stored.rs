//! What becomes of a resource's attributes on their way in: what every row stores of them, and
//! the names by which its service and the other resources it tells of are looked for. The rows
//! of the last Node servers are found by the same names, so both must stay as they were.
//!
//! `node_resources_as_stored.json` holds, for each resource, what the last Node server made of
//! it: its own functions wrote the file (`normalizeHostNameAttributesInPlace`,
//! `normalizeCloudPlatformAttribute`, `stampServerlessFunctionNameAttribute`,
//! `getServiceNameFromAttributes`, `TelemetryUtil.getAttributes` and every `autoDiscover...`).

use super::key_resources::{requests, rows, rows_in, text};
use super::otlp_http_grpc::TestHarness;
use super::service_facts::post;
use super::service_resolution::harness;
use async_trait::async_trait;
use axum::body::Body;
use http::{Method, Request, StatusCode};
use ou_telemetry::auth::HEADER_ONEUPTIME_TOKEN;
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::otlp_http::build_otlp_http_router;
use ou_telemetry::service_resolution::{
    ServiceResolution, ServiceResolutionError, TelemetryServiceStore, SERVICE_NAME_HEADER,
};
use parking_lot::Mutex;
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use tower::ServiceExt;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

const TOKEN: &str = "srv-token";
const PROJECT: &str = "proj-1";

/// One resource, and what the last Node server made of it.
#[derive(Deserialize)]
struct Case {
    case: String,
    /// The service the request names in its header.
    header: Option<String>,
    resource: Value,
    /// Its attributes, as each row stores them.
    stored: BTreeMap<String, String>,
    /// The name its service was looked for by: Node cut the white space round it as it did so.
    service: Option<String>,
    /// The kind and the name of each other resource that is looked for.
    looked: BTreeSet<(String, String)>,
}

/// Finds every service and resource, and remembers by which names they were looked for.
#[derive(Default)]
struct Looked {
    services: Mutex<Vec<String>>,
    resources: Mutex<BTreeSet<(String, String)>>,
}

fn found(id: &str) -> ServiceResolution {
    ServiceResolution {
        service_id: id.to_string(),
        retain_telemetry_data_for_days: None,
        telemetry_retention_config: None,
    }
}

#[async_trait]
impl TelemetryServiceStore for Looked {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        self.services.lock().push(service_name.to_string());
        Ok(Some(found("service")))
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }

    async fn find_or_create_resource(
        &self,
        _project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let kind = format!("{:?}", resource.kind);
        self.resources
            .lock()
            .insert((kind.clone(), resource.identifier.clone()));
        Ok(Some(found(&kind)))
    }
}

async fn send(h: &TestHarness, path: &str, header: Option<&str>, body: &Value) -> TestResult {
    let mut request = Request::builder()
        .method(Method::POST)
        .uri(path)
        .header(HEADER_ONEUPTIME_TOKEN, TOKEN)
        .header("content-type", "application/json");
    if let Some(service) = header {
        request = request.header(SERVICE_NAME_HEADER, service);
    }
    let answer = build_otlp_http_router(Arc::clone(&h.service))
        .oneshot(request.body(Body::from(serde_json::to_vec(body)?))?)
        .await?;
    assert_eq!(answer.status(), StatusCode::OK, "{path}");
    Ok(())
}

/// The attributes of its resource that `row` stores.
fn of_the_resource(row: &Value) -> BTreeMap<String, String> {
    let attributes = row["attributes"].as_object();
    attributes
        .into_iter()
        .flatten()
        .filter(|(key, _)| key.starts_with("resource."))
        .map(|(key, value)| (key.clone(), value.as_str().unwrap_or_default().to_string()))
        .collect()
}

#[tokio::test]
async fn a_resource_is_stored_and_looked_for_as_node_did() -> TestResult {
    let cases: Vec<Case> =
        serde_json::from_str(include_str!("../fixtures/node_resources_as_stored.json"))?;
    assert!(cases.len() > 100, "{} cases", cases.len());
    let mut wrong = Vec::new();
    for case in &cases {
        let store = Arc::new(Looked::default());
        let h = TestHarness::with_store(store.clone())?;
        let [logs, traces, metrics, profiles] = requests(Some(&case.resource));
        // Metrics tell of every kind of resource, so they go first and are judged alone.
        for (n, (path, _, body)) in [metrics, logs, traces, profiles].iter().enumerate() {
            send(&h, path, case.header.as_deref(), body).await?;
            if n > 0 {
                continue;
            }
            let services: Vec<String> = store.services.lock().clone();
            // One of white space alone names none.
            let expected: Vec<&str> = (case.service.iter())
                .map(|name| name.trim())
                .filter(|name| !name.is_empty())
                .collect();
            if services != expected {
                wrong.push(format!(
                    "{}: its service is looked for as {services:?}, not {expected:?}",
                    case.case
                ));
            }
            let looked = store.resources.lock().clone();
            if looked != case.looked {
                wrong.push(format!(
                    "{}: looked for {looked:?}, not {:?}",
                    case.case, case.looked
                ));
            }
        }
        let mut tables = BTreeSet::new();
        for (table, row) in rows(&h, PROJECT).await? {
            // An exception holds the attributes of its event, and none of its resource.
            if !row["attributes"].is_object() || table.starts_with("Exception") {
                continue;
            }
            let stored = of_the_resource(&row);
            if stored != case.stored {
                wrong.push(format!(
                    "{}: {table} stores {stored:?}, not {:?}",
                    case.case, case.stored
                ));
            }
            tables.insert(table);
        }
        for table in ["LogItemV3", "SpanItemV3", "MetricItemV3", "ProfileItemV3"] {
            assert!(tables.contains(table), "{}: no row of {table}", case.case);
        }
    }
    assert!(
        wrong.is_empty(),
        "{} wrong:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
    Ok(())
}

/// A host that reports its name in capital letters, as Windows does, or in two spellings, is one
/// host: the one that is there already, also when its row spells it another way. Its rows name it
/// as its row does, which is what its pages and monitors ask for.
#[tokio::test]
async fn a_host_is_one_host_however_it_spells_its_name() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for (table, name) in [("Host", "primary01"), ("DockerHost", "Docker-1")] {
        sqlx::query(sqlx::AssertSqlSafe(format!(
            r#"INSERT INTO "{table}" ("version", "projectId", "name", "slug", "hostIdentifier")
               VALUES (1, $1::uuid, 'Named by hand', $2, $2)"#
        )))
        .bind(&h.project_id)
        .bind(name)
        .execute(&h.pool)
        .await?;
    }
    let windows = |name: &str| json!([text("host.name", name), text("os.type", "windows")]);
    let of = |runtime: &str, key: &str, name: &str| {
        json!([
            text(key, name),
            text("container.runtime", runtime),
            text("container.name", "web")
        ])
    };
    for resource in [
        windows("PRIMARY01"),
        windows("primary01"),
        windows(" MÜLLER-PC "),
        of("docker", "host.name", "DOCKER-1"),
        of("docker", "host.name", "docker-1"),
        of("podman", "k8s.node.name", " Node-A "),
    ] {
        for (path, _, body) in requests(Some(&resource)) {
            post(&h, path, "application/json", serde_json::to_vec(&body)?).await?;
        }
    }
    for (table, expected) in [
        (
            "Host",
            vec![("Named by hand", "primary01"), ("müller-pc", "müller-pc")],
        ),
        ("DockerHost", vec![("Named by hand", "docker-1")]),
        ("PodmanHost", vec![("node-a", "node-a")]),
    ] {
        let hosts: Vec<(String, String)> = sqlx::query_as(sqlx::AssertSqlSafe(format!(
            r#"SELECT "name", "hostIdentifier" FROM "{table}"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "createdAt""#
        )))
        .bind(&h.project_id)
        .fetch_all(&h.pool)
        .await?;
        let hosts: Vec<(&str, &str)> = hosts
            .iter()
            .map(|(name, identifier)| (name.as_str(), identifier.as_str()))
            .collect();
        assert_eq!(hosts, expected, "{table}");
    }
    let mut named = BTreeSet::new();
    for (table, row) in rows_in(&h.wal, &h.project_id).await? {
        if let Some(name) = row["attributes"]["resource.host.name"].as_str() {
            named.insert((table, name.to_string()));
        }
    }
    let expected: BTreeSet<(String, String)> =
        ["LogItemV3", "SpanItemV3", "MetricItemV3", "ProfileItemV3"]
            .iter()
            .flat_map(|table| {
                ["primary01", "müller-pc", "docker-1"]
                    .map(|name| (table.to_string(), name.to_string()))
            })
            .collect();
    assert_eq!(named, expected);
    Ok(())
}

/// The collector that a host's own page installs says which host it is for: what it sends is that
/// host's, whatever the machine calls itself, and no second host is made of the machine's name.
#[tokio::test]
async fn what_the_collector_of_a_host_sends_is_that_hosts() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    // Added by hand: one by its full name, one by its address.
    let added = ["10.0.0.7", "web-prod-01.example.com"];
    for name in added {
        sqlx::query(
            r#"INSERT INTO "Host" ("version", "projectId", "name", "slug", "hostIdentifier")
               VALUES (1, $1::uuid, 'Named by hand', $2, $2)"#,
        )
        .bind(&h.project_id)
        .bind(name)
        .execute(&h.pool)
        .await?;
    }
    let sent = |machine: &str, installed_for: &str| {
        json!([
            text("host.name", machine),
            text("os.type", "linux"),
            text("oneuptime.host.identifier", installed_for)
        ])
    };
    for resource in [
        sent("web-prod-01", "web-prod-01.example.com"),
        sent("WEB-PROD-01", " Web-Prod-01.Example.com "),
        sent("db-prod-01", "10.0.0.7"),
        // A name of nothing but spaces says nothing.
        sent("mail-01", " "),
    ] {
        for (path, _, body) in requests(Some(&resource)) {
            post(&h, path, "application/json", serde_json::to_vec(&body)?).await?;
        }
    }

    let hosts: Vec<(String, String)> = sqlx::query_as(
        r#"SELECT "hostIdentifier", "name" FROM "Host"
           WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL ORDER BY "hostIdentifier""#,
    )
    .bind(&h.project_id)
    .fetch_all(&h.pool)
    .await?;
    let host = |identifier: &str, name: &str| (identifier.to_string(), name.to_string());
    assert_eq!(
        hosts,
        [
            host(added[0], "Named by hand"),
            host("mail-01", "mail-01"),
            host(added[1], "Named by hand"),
        ]
    );
    let mut named = BTreeSet::new();
    for (table, row) in rows_in(&h.wal, &h.project_id).await? {
        let attributes = &row["attributes"];
        assert_eq!(
            attributes["resource.oneuptime.host.identifier"],
            Value::Null,
            "{table}: {row}"
        );
        if let Some(name) = attributes["resource.host.name"].as_str() {
            named.insert((table, name.to_string()));
        }
    }
    let expected: BTreeSet<(String, String)> =
        ["LogItemV3", "SpanItemV3", "MetricItemV3", "ProfileItemV3"]
            .iter()
            .flat_map(|table| [added[0], added[1], "mail-01"].map(|name| host(table, name)))
            .collect();
    assert_eq!(named, expected);
    Ok(())
}
