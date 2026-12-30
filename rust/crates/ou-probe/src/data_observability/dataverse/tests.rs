use super::*;
use crate::test_support::serve;
use axum::{http::HeaderMap, routing::post, Json, Router};
use http::{HeaderValue, Method};
use ou_data_source_reader::engines::dataverse::DataverseCatalog;
use ou_http_kit::Hosts;
use ou_security_connectors::testing::{answer, path_of, query_of, with_header, FakeApi};
use ou_security_connectors::transport::HttpRequest;
use std::net::{IpAddr, Ipv4Addr};
use tokio::net::TcpListener;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

const CONNECTION: &str = r#"{"url":"https://contoso.crm.dynamics.com","clientId":"22222222-2222-2222-2222-222222222222","clientSecret":"test-secret"}"#;
const TENANT: &str = "11111111-1111-1111-1111-111111111111";
/// The tables of [`environment`]: a core one, one made in it, and two that apps brought.
const TABLES: [(&str, bool); 4] = [
    ("account", false),
    ("cr8a3_order", true),
    ("msdyn_ocsession", true),
    ("msdyn_workorder", true),
];

/// An environment that counts the rows of every table but `uncounted`.
fn environment(uncounted: &'static str) -> Arc<FakeApi> {
    FakeApi::new(move |request, _| {
        let path = path_of(request);
        let asked = |parameter| query_of(request, parameter).unwrap_or_default();
        if path == format!("/{TENANT}/oauth2/v2.0/token") {
            let token = json!({"access_token": "token", "expires_in": 3600});
            return Ok(answer(200, &token));
        }
        Ok(match path.trim_start_matches("/api/data/v9.2") {
            "/" => with_header(
                answer(401, &Value::Null),
                "www-authenticate",
                &format!("Bearer authorization_uri=https://login.microsoftonline.com/{TENANT}/"),
            ),
            "/EntityDefinitions" => {
                let named = asked("$filter");
                let listed: Vec<Value> = TABLES
                    .iter()
                    .filter(|(name, _)| named.is_empty() || named.contains(name))
                    .map(|(name, is_custom)| {
                        json!({
                            "LogicalName": name,
                            "EntitySetName": format!("{name}s"),
                            "TableType": "Standard",
                            "IsCustomEntity": is_custom,
                            "Attributes": [{
                                "LogicalName": "name",
                                "AttributeType": "String",
                                "IsValidForRead": true,
                                "RequiredLevel": {"Value": "ApplicationRequired"},
                                "ColumnNumber": 1
                            }]
                        })
                    })
                    .collect();
                answer(200, &json!({ "value": listed }))
            }
            "/RetrieveTotalRecordCount(EntityNames=@p1)" => {
                let names: Vec<String> = serde_json::from_str(&asked("@p1")).unwrap_or_default();
                if names.iter().any(|name| name == uncounted) {
                    let message = format!("Entity {uncounted} is not valid for read.");
                    let refusal = json!({"code": "0x80040216", "message": message});
                    answer(400, &json!({ "error": refusal }))
                } else {
                    let counts = json!({"Values": vec![5; names.len()], "Keys": names});
                    answer(200, &json!({ "EntityRecordCountCollection": counts }))
                }
            }
            _ => answer(
                200,
                &json!({"value": [{"modifiedon": "2026-01-01T00:00:00Z"}]}),
            ),
        })
    })
}

/// Work as the server hands it out, with `more` in it.
fn work(more: Value) -> Result<DataObservabilityProbeStoreWork, &'static str> {
    let mut item = json!({
        "dataStoreId": "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa",
        "engine": "dataverse",
        "probeConnectionVariable": "DATAVERSE",
        "queryHistoryLookbackInSeconds": 3600,
    });
    if let (Some(item), Value::Object(more)) = (item.as_object_mut(), more) {
        item.extend(more);
    }
    read_probe_collect_work(&item).ok_or("not work")
}

/// What the probe sends of the environment.
async fn collected(
    environment: &Arc<FakeApi>,
    work: &DataObservabilityProbeStoreWork,
) -> Result<Value, Box<dyn std::error::Error>> {
    let transport: Arc<dyn ConnectorTransport> = environment.clone();
    let snapshot = collect_dataverse_through(
        transport,
        &CollectCtx {
            connection_string: CONNECTION,
            work,
            secrets: &connection_secrets(CONNECTION),
            trusted_cas: &TrustedCas::default(),
            policy: &default_data_observability_ssrf_policy(),
        },
    )
    .await?;
    Ok(serde_json::to_value(snapshot)?)
}

fn names(tables: &Value) -> Vec<&str> {
    let tables = tables.as_array().map(Vec::as_slice).unwrap_or_default();
    tables
        .iter()
        .filter_map(|table| table["name"].as_str())
        .collect()
}

fn warned(report: &Value, words: &str) -> bool {
    let warnings = report["warnings"].as_array();
    warnings.is_some_and(|warnings| {
        warnings
            .iter()
            .filter_map(Value::as_str)
            .any(|warning| warning.contains(words))
    })
}

#[tokio::test]
async fn the_chosen_tables_are_watched_and_the_others_only_named() -> TestResult {
    let work = work(json!({"watchedTables": ["msdyn_workorder"]}))?;
    let report = collected(&environment(""), &work).await?;

    assert_eq!(
        names(&report["tables"]),
        ["account", "cr8a3_order", "msdyn_workorder"]
    );
    assert_eq!(
        report["unwatchedTables"],
        json!([{"schema": "dbo", "name": "msdyn_ocsession"}])
    );
    assert_eq!(report["isComplete"], true);
    assert_eq!(report["warnings"], json!([]));
    // Said, so that the server forgets what it skipped before.
    assert_eq!(report.get("skippedTables"), Some(&Value::Null));
    assert_eq!(
        report["target"],
        json!({"databaseName": "contoso", "host": "contoso.crm.dynamics.com", "port": 443})
    );
    let order = &report["tables"][1];
    assert_eq!(order["schema"], "dbo");
    assert_eq!(order["entitySetName"], "cr8a3_orders");
    assert_eq!(order["estimatedRows"], 5);
    assert!(order["secondsSinceChange"].is_u64());
    assert_eq!(order["isChangeTimeFromData"], true);
    assert_eq!(order.get("columnsNotRead"), None);
    // Only what the app asks for: a row may be without it.
    assert_eq!(order["columns"][0]["isNullable"], true);
    Ok(())
}

#[tokio::test]
async fn a_table_refused_lately_is_left_alone_and_stays_known() -> TestResult {
    let first = collected(&environment("cr8a3_order"), &work(json!({}))?).await?;
    let skipped = &first["skippedTables"];
    assert_eq!(skipped["tables"][0]["table"], "cr8a3_order");
    assert_eq!(skipped["tables"][0]["read"], "RowCount");
    assert_eq!(skipped["tables"][1], Value::Null);
    assert!(warned(&first, "could not be read (cr8a3_order)"), "{first}");
    assert_eq!(first["tables"][0]["estimatedRows"], 5);
    assert_eq!(first["tables"][1]["estimatedRows"], Value::Null);

    let environment = environment("cr8a3_order");
    let second = collected(&environment, &work(json!({ "skippedTables": skipped }))?).await?;
    let counted: Vec<String> = environment
        .requests()
        .iter()
        .filter_map(|request| query_of(request, "@p1"))
        .collect();
    assert_eq!(counted, [r#"["account"]"#]);
    assert_eq!(&second["skippedTables"], skipped);
    assert!(
        warned(&second, "is skipped until its next try (cr8a3_order)"),
        "{second}"
    );
    // The rest of it is read as before.
    assert_eq!(names(&second["tables"]), ["account", "cr8a3_order"]);
    assert!(second["tables"][1]["secondsSinceChange"].is_u64());
    Ok(())
}

#[tokio::test]
async fn columns_left_for_later_are_not_columns_that_are_gone() -> TestResult {
    let environment = environment("");
    let work = work(json!({"queryHistoryLookbackInSeconds": 0}))?;
    let report = collected(&environment, &work).await?;
    assert_eq!(names(&report["tables"]), ["account", "cr8a3_order"]);
    for table in report["tables"].as_array().ok_or("no tables")? {
        assert_eq!(table["columns"], Value::Null);
        assert_eq!(table["columnsNotRead"], true);
    }
    assert!(environment
        .requests()
        .iter()
        .all(|request| query_of(request, "$expand").is_none()));
    Ok(())
}

#[tokio::test]
async fn a_check_the_sql_endpoint_does_not_answer_says_so() -> TestResult {
    struct LocalhostHosts;

    #[async_trait]
    impl Hosts for LocalhostHosts {
        async fn addresses(&self, _host: &str, _port: u16) -> Result<Vec<IpAddr>, String> {
            Ok(vec![IpAddr::V4(Ipv4Addr::LOCALHOST)])
        }
    }

    let work = work(json!({"checks": [{
        "checkId": "cccccccc-cccc-4ccc-8ccc-cccccccccccc",
        "type": "Row Count",
        "isSegmented": false,
        "sql": "SELECT COUNT(*) AS value FROM dbo.account WHERE name = @p0",
        "params": ["O'Brien"],
    }]}))?;
    let mut catalog = DataverseCatalog::open(CONNECTION, &LocalhostHosts, environment(""))
        .await
        .map_err(EngineError::into_message)?;
    let mut checks = SharedSessionCheckRunner(&mut catalog);
    let (_, results, _) = execute_checks_and_freshness(&work, &[], Utc::now(), &mut checks).await;
    let results = results.ok_or("no results")?;
    let error = results[0].error.as_deref().unwrap_or_default();
    assert!(error.starts_with("Dataverse's SQL endpoint"), "{error}");
    Ok(())
}

#[tokio::test]
async fn the_readers_requests_go_out_through_the_guarded_client() -> TestResult {
    let app = Router::new().route(
        "/token",
        post(|asked: HeaderMap, body: String| async move {
            let mut headers = HeaderMap::new();
            headers.append("x-note", HeaderValue::from_static("one"));
            headers.append("x-note", HeaderValue::from_static("two"));
            let sent = |name| asked.get(name).and_then(|value| value.to_str().ok());
            let heard = json!([sent("accept"), sent("content-type"), body]);
            (headers, Json(heard))
        }),
    );
    let address = serve(app).await?;
    let client = GuardedHttpClient::new(
        &TrustedCas::default(),
        &default_data_observability_ssrf_policy(),
        REQUEST_TIMEOUT,
    );
    let request = HttpRequest::new(
        Method::POST,
        format!("http://{address}/token"),
        REQUEST_TIMEOUT,
    )
    .header("Accept", "application/json")
    .form(&[("scope", "a b"), ("client_secret", "x&y")]);
    let answered = ConnectorTransport::send(&client, request).await?;
    assert_eq!(answered.status, 200);
    assert_eq!(answered.header("x-note"), Some("one, two"));
    assert_eq!(
        serde_json::from_str::<Value>(&answered.body_text)?,
        json!([
            "application/json",
            "application/x-www-form-urlencoded",
            "scope=a+b&client_secret=x%26y"
        ])
    );

    let closed = TcpListener::bind("127.0.0.1:0").await?.local_addr()?;
    let request = HttpRequest::new(Method::GET, format!("http://{closed}/"), REQUEST_TIMEOUT);
    let refused = ConnectorTransport::send(&client, request).await.err();
    assert_eq!(
        refused.map(|error| error.message).as_deref(),
        Some("connect ECONNREFUSED")
    );
    Ok(())
}
