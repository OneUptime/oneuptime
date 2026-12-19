//! Each tool's reader against its own API's answers (Node's `BiDashboards.test.ts`, at
//! `9d77202ce4e`): what it asks, and what it makes of what it is told.

use super::connectors::{
    census_sync, read_bi_tool, read_census, read_hightouch, read_looker, read_metabase,
    read_superset, read_tableau, BiDashboardRead, BiReadInput, POWER_BI_NOT_READ,
};
use super::matching::build_bi_dashboard_upstream;
use super::sync::warning_text;
use crate::data_observability::bi::matching::named_bi_table_source;
use crate::data_observability::bi::tables::BiTableRef;
use crate::data_observability::bi_lineage::{BiSource, DashboardDataset, DashboardUpstream};
use ou_security_connectors::testing::{answer, field_of, json_of, path_of, FakeApi};
use ou_security_connectors::{ConnectorTransport, HttpRequest};
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::sync::Arc;

type Routes = HashMap<String, Value>;

/// A tool answering by `METHOD /path`; a path it does not know is a 404.
fn fake(routes: &[(&str, Value)]) -> Arc<FakeApi> {
    let routes: Routes = routes
        .iter()
        .map(|(key, body)| ((*key).to_string(), body.clone()))
        .collect();
    FakeApi::new(move |request: &HttpRequest, _| {
        let key = format!("{} {}", request.method, path_of(request));
        Ok(match routes.get(&key) {
            Some(body) => answer(200, body),
            None => answer(404, &json!({ "message": format!("no route {key}") })),
        })
    })
}

fn credentials(value: Value) -> Map<String, Value> {
    value.as_object().cloned().unwrap_or_default()
}

fn input<'a>(
    base_url: &'a str,
    credentials: &'a Map<String, Value>,
    transport: &'a dyn ConnectorTransport,
) -> BiReadInput<'a> {
    BiReadInput {
        base_url,
        credentials,
        transport,
    }
}

/// Each table as `database.schema.table`, what it has of them.
fn tables(dashboard: &BiDashboardRead) -> Vec<String> {
    dashboard
        .tables
        .iter()
        .map(|table| {
            [
                table.database.as_deref(),
                table.schema.as_deref(),
                Some(table.table.as_str()),
            ]
            .into_iter()
            .flatten()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join(".")
        })
        .collect()
}

fn postgres(server: Option<&str>) -> BiSource {
    BiSource {
        kind: "PostgreSQL".to_string(),
        engine: Some("postgresql".to_string()),
        server: server.map(str::to_string),
        database: Some("orders".to_string()),
        location: None,
    }
}

#[tokio::test]
async fn metabase_a_cards_table_and_a_native_questions_tables_with_the_database_each_is_in() {
    let api = fake(&[
        (
            "GET /api/database",
            json!({ "data": [{
                "id": 1, "name": "Orders", "engine": "postgres",
                "details": { "dbname": "orders", "host": "orders-db" },
            }] }),
        ),
        (
            "GET /api/table",
            json!([{ "id": 10, "name": "orders", "schema": "public", "db_id": 1 }]),
        ),
        (
            "GET /api/collection",
            json!([{ "id": 5, "name": "Finance" }]),
        ),
        (
            "GET /api/dashboard/",
            json!([{ "id": 42, "name": "Revenue", "collection_id": 5 }]),
        ),
        (
            "GET /api/dashboard/42",
            json!({
                "id": 42, "name": "Revenue", "collection_id": 5,
                "updated_at": "2026-11-01T10:00:00Z",
                "creator": { "common_name": "Ana Lima" },
                "dashcards": [
                    { "card": { "table_id": 10 } },
                    { "card": { "dataset_query": {
                        "type": "native", "database": 1,
                        "native": { "query": "select * from public.refunds" },
                    } } },
                ],
            }),
        ),
    ]);
    let keys = credentials(json!({ "apiKey": "mb_secret" }));
    let read = read_metabase(&input("https://metabase.acme.com", &keys, api.as_ref())).await;
    let dashboards = read.unwrap_or_default();
    assert_eq!(dashboards.len(), 1);
    let dashboard = &dashboards[0];
    assert_eq!(dashboard.external_id, "42");
    assert_eq!(dashboard.name, "Revenue");
    assert_eq!(
        dashboard.url.as_deref(),
        Some("https://metabase.acme.com/dashboard/42")
    );
    assert_eq!(dashboard.folder.as_deref(), Some("Finance"));
    assert_eq!(dashboard.owner.as_deref(), Some("Ana Lima"));
    assert_eq!(
        dashboard.changed_at.map(|at| at.to_rfc3339()),
        Some("2026-11-01T10:00:00+00:00".to_string())
    );
    assert_eq!(
        tables(dashboard),
        ["orders.public.orders", "orders.public.refunds"]
    );
    assert_eq!(dashboard.tables[0].engine.as_deref(), Some("postgres"));
    assert_eq!(
        dashboard.upstream,
        Some(DashboardUpstream {
            datasets: Vec::new(),
            sources: vec![postgres(Some("orders-db"))],
        })
    );
    let requests = api.requests();
    assert_eq!(requests[0].header_value("x-api-key"), Some("mb_secret"));
    assert_eq!(requests[0].header_value("Accept"), Some("application/json"));
}

#[tokio::test]
async fn metabase_signs_in_with_a_user_and_password_without_an_api_key() {
    let api = fake(&[
        ("POST /api/session", json!({ "id": "session-1" })),
        ("GET /api/database", json!([])),
        ("GET /api/table", json!([])),
        // A key that may not list collections still reads dashboards.
        (
            "GET /api/dashboard/",
            json!([{ "id": 7, "archived": true }, { "id": 8 }]),
        ),
        ("GET /api/dashboard/8", json!({ "id": 8, "name": null })),
    ]);
    let keys = credentials(json!({ "username": "ana", "password": "pw" }));
    let dashboards = read_metabase(&input("https://mb.acme.com", &keys, api.as_ref()))
        .await
        .unwrap_or_default();
    // The archived one is not read; a name the dashboard leaves null is its summary's, else none.
    assert_eq!(
        dashboards
            .iter()
            .map(|dashboard| (dashboard.external_id.as_str(), dashboard.name.as_str()))
            .collect::<Vec<_>>(),
        [("8", "Dashboard 8")]
    );
    assert_eq!(dashboards[0].upstream, None);
    let requests = api.requests();
    assert_eq!(
        json_of(&requests[0]),
        json!({ "username": "ana", "password": "pw" })
    );
    assert_eq!(
        requests[1].header_value("X-Metabase-Session"),
        Some("session-1")
    );
    let missing = read_metabase(&input(
        "https://mb.acme.com",
        &credentials(json!({ "username": "ana" })),
        api.as_ref(),
    ))
    .await;
    assert_eq!(
        missing.err().as_deref(),
        Some("The Metabase credentials need \"password\".")
    );
}

#[tokio::test]
async fn superset_a_datasets_table_and_a_virtual_datasets_sql() {
    let api = fake(&[
        (
            "POST /api/v1/security/login",
            json!({ "access_token": "jwt" }),
        ),
        (
            "GET /api/v1/dashboard/",
            json!({ "result": [{
                "id": 7, "dashboard_title": "Ops", "url": "/superset/dashboard/ops/",
                "changed_on_utc": "2026-11-01T00:00:00+00:00",
                "owners": [{ "first_name": "Sam", "last_name": "Lee" }],
            }] }),
        ),
        (
            "GET /api/v1/dashboard/7/datasets",
            json!({ "result": [
                {
                    "table_name": "orders", "schema": "public",
                    "database": { "database_name": "orders", "backend": "postgresql" },
                    "sql": null,
                },
                {
                    "table_name": "virtual",
                    "database": { "database_name": "orders", "backend": "postgresql" },
                    "sql": "SELECT * FROM public.refunds",
                },
            ] }),
        ),
    ]);
    let keys = credentials(json!({ "username": "oneuptime", "password": "pw" }));
    let dashboards = read_superset(&input("https://superset.acme.com", &keys, api.as_ref()))
        .await
        .unwrap_or_default();
    let dashboard = &dashboards[0];
    assert_eq!(dashboard.external_id, "7");
    assert_eq!(dashboard.name, "Ops");
    assert_eq!(
        dashboard.url.as_deref(),
        Some("https://superset.acme.com/superset/dashboard/ops/")
    );
    assert_eq!(dashboard.owner.as_deref(), Some("Sam Lee"));
    assert_eq!(
        tables(dashboard),
        ["orders.public.orders", "orders.public.refunds"]
    );
    let dataset = |name: &str, workspace: &str| DashboardDataset {
        id: None,
        name: name.to_string(),
        workspace: Some(workspace.to_string()),
        sources: vec![postgres(None)],
    };
    assert_eq!(
        dashboard.upstream,
        Some(DashboardUpstream {
            datasets: vec![dataset("orders", "public"), dataset("virtual", "orders")],
            sources: vec![postgres(None)],
        })
    );
    let requests = api.requests();
    assert_eq!(
        json_of(&requests[0]),
        json!({ "username": "oneuptime", "password": "pw", "provider": "db", "refresh": false })
    );
    assert_eq!(
        requests[1].header_value("Authorization"),
        Some("Bearer jwt")
    );
    // `encodeURIComponent` leaves the parentheses.
    assert!(requests[1].url.ends_with("?q=(page%3A0%2Cpage_size%3A100)"));
}

#[tokio::test]
async fn tableau_the_metadata_apis_upstream_tables_page_after_page() {
    let api = FakeApi::new(|request: &HttpRequest, asked| {
        if request.url.ends_with("/auth/signin") {
            return Ok(answer(
                200,
                &json!({ "credentials": { "token": "tok", "site": { "contentUrl": "acme" } } }),
            ));
        }
        let page = asked + 1;
        Ok(answer(
            200,
            &json!({ "data": { "dashboardsConnection": {
                "nodes": [{
                    "luid": format!("d{page}"),
                    "name": format!("Dashboard {page}"),
                    "path": format!("Workbook/Dashboard{page}"),
                    "workbook": { "name": "Workbook", "projectName": "Sales", "owner": { "name": "Kim" } },
                    "upstreamTables": [{
                        "name": "orders", "schema": "public",
                        "database": { "name": "orders", "connectionType": "postgres" },
                    }],
                }],
                "pageInfo": { "hasNextPage": page == 1, "endCursor": "c1" },
            } } }),
        ))
    });
    let keys = credentials(json!({ "tokenName": "t", "tokenSecret": "s", "site": "acme" }));
    let dashboards = read_tableau(&input("https://tableau.acme.com", &keys, api.as_ref()))
        .await
        .unwrap_or_default();
    assert_eq!(
        dashboards
            .iter()
            .map(|dashboard| dashboard.external_id.as_str())
            .collect::<Vec<_>>(),
        ["d1", "d2"]
    );
    assert_eq!(
        dashboards[0].url.as_deref(),
        Some("https://tableau.acme.com/#/site/acme/views/Workbook/Dashboard1")
    );
    assert_eq!(dashboards[0].folder.as_deref(), Some("Sales"));
    assert_eq!(dashboards[0].owner.as_deref(), Some("Kim"));
    assert_eq!(tables(&dashboards[0]), ["orders.public.orders"]);
    assert_eq!(
        dashboards[0].upstream,
        Some(DashboardUpstream {
            datasets: Vec::new(),
            sources: vec![postgres(None)],
        })
    );
    let requests = api.requests();
    assert_eq!(
        json_of(&requests[0])["credentials"],
        json!({
            "personalAccessTokenName": "t",
            "personalAccessTokenSecret": "s",
            "site": { "contentUrl": "acme" },
        })
    );
    assert_eq!(requests[1].header_value("X-Tableau-Auth"), Some("tok"));
    assert_eq!(json_of(&requests[1])["variables"], json!({ "after": null }));
    assert_eq!(json_of(&requests[2])["variables"], json!({ "after": "c1" }));
}

#[tokio::test]
async fn tableau_errors_without_data_say_what_the_metadata_api_said() {
    let api = FakeApi::new(|request: &HttpRequest, _| {
        Ok(if request.url.ends_with("/auth/signin") {
            answer(200, &json!({ "credentials": { "token": "tok" } }))
        } else {
            answer(
                200,
                &json!({ "errors": [{ "message": "Metadata API is off" }], "data": null }),
            )
        })
    });
    let keys = credentials(json!({ "tokenName": "t", "tokenSecret": "s" }));
    let read = read_tableau(&input("https://tableau.acme.com", &keys, api.as_ref())).await;
    assert_eq!(
        read.err().as_deref(),
        Some("Tableau's Metadata API answered: Metadata API is off")
    );
}

#[tokio::test]
async fn looker_each_tiles_explore_by_its_base_views_sql_table_name() {
    let api = fake(&[
        ("POST /api/4.0/login", json!({ "access_token": "tok" })),
        (
            "GET /api/4.0/dashboards",
            json!([{ "id": "12", "title": "Board" }]),
        ),
        (
            "GET /api/4.0/dashboards/12",
            json!({
                "id": "12", "title": "Board", "folder": { "name": "Shared" },
                "dashboard_elements": [
                    { "query": { "model": "shop", "view": "orders" } },
                    // The same explore again, and one whose explore is not readable.
                    { "look": { "query": { "model": "Shop", "view": "Orders" } } },
                    { "result_maker": { "query": { "model": "shop", "view": "hidden" } } },
                ],
            }),
        ),
        (
            "GET /api/4.0/lookml_models/shop/explores/orders",
            json!({ "sql_table_name": "analytics.orders" }),
        ),
    ]);
    let keys = credentials(json!({ "clientId": "id", "clientSecret": "secret" }));
    let dashboards = read_looker(&input("https://acme.cloud.looker.com", &keys, api.as_ref()))
        .await
        .unwrap_or_default();
    let dashboard = &dashboards[0];
    assert_eq!(dashboard.external_id, "12");
    assert_eq!(
        dashboard.url.as_deref(),
        Some("https://acme.cloud.looker.com/dashboards/12")
    );
    assert_eq!(dashboard.folder.as_deref(), Some("Shared"));
    assert_eq!(tables(dashboard), ["analytics.orders"]);
    let explore = |name: &str| DashboardDataset {
        id: Some(format!("looker:shop/{name}")),
        name: name.to_string(),
        workspace: Some("shop".to_string()),
        sources: Vec::new(),
    };
    assert_eq!(
        dashboard.upstream,
        Some(DashboardUpstream {
            datasets: vec![explore("orders"), explore("hidden")],
            sources: Vec::new(),
        })
    );
    let requests = api.requests();
    assert_eq!(field_of(&requests[0], "client_id").as_deref(), Some("id"));
    assert_eq!(
        field_of(&requests[0], "client_secret").as_deref(),
        Some("secret")
    );
    assert_eq!(requests[1].header_value("Authorization"), Some("token tok"));
}

#[tokio::test]
async fn hightouch_each_sync_from_its_models_tables_to_its_destination() {
    let api = fake(&[
        (
            "GET /api/v1/syncs",
            json!({ "data": [
                { "id": "s1", "modelId": "m1", "destinationId": "d1", "lastRunAt": "2026-11-02T00:00:00Z" },
                { "id": "s2", "modelId": "m2", "slug": "leads" },
            ], "hasMore": false }),
        ),
        (
            "GET /api/v1/models",
            json!({ "data": [
                { "id": "m1", "name": "Customers", "table": { "name": "analytics.customers" } },
                { "id": "m2", "raw": { "sql": "select * from crm.leads join crm.owners on true" } },
            ] }),
        ),
        (
            "GET /api/v1/destinations",
            json!({ "data": [{ "id": "d1", "name": "Salesforce" }] }),
        ),
    ]);
    let keys = credentials(json!({ "apiKey": "ht" }));
    let dashboards = read_hightouch(&input("", &keys, api.as_ref())).await;
    let dashboards = dashboards.unwrap_or_default();
    assert_eq!(
        dashboards
            .iter()
            .map(|dashboard| (dashboard.external_id.as_str(), dashboard.name.as_str()))
            .collect::<Vec<_>>(),
        [("s1", "Customers to Salesforce"), ("s2", "leads")]
    );
    assert_eq!(tables(&dashboards[0]), ["analytics.customers"]);
    assert_eq!(dashboards[0].folder.as_deref(), Some("Reverse ETL"));
    assert_eq!(dashboards[0].url, None);
    assert_eq!(
        dashboards[0].changed_at.map(|at| at.to_rfc3339()),
        Some("2026-11-02T00:00:00+00:00".to_string())
    );
    // A named model is what the sync is built on; a table without an engine names no source.
    assert_eq!(
        dashboards[0].upstream,
        Some(DashboardUpstream {
            datasets: vec![DashboardDataset {
                id: Some("hightouch:m1".to_string()),
                name: "Customers".to_string(),
                workspace: None,
                sources: Vec::new(),
            }],
            sources: Vec::new(),
        })
    );
    // A model of SQL alone, to no destination: named for its sync, its tables the SQL's.
    assert_eq!(tables(&dashboards[1]), ["crm.leads", "crm.owners"]);
    assert_eq!(dashboards[1].upstream, None);
    let requests = api.requests();
    assert!(requests[0]
        .url
        .starts_with("https://api.hightouch.com/api/v1/syncs?limit=100&offset=0"));
    assert_eq!(requests[0].header_value("Authorization"), Some("Bearer ht"));
}

#[test]
fn a_census_sync_is_its_sources_table_to_its_destination() {
    let sync = json!({
        "id": 9, "label": null,
        "source_attributes": { "object": {
            "table_catalog": "warehouse", "table_schema": "marts", "table_name": "accounts",
        } },
        "destination_attributes": { "object": "Account" },
        "updated_at": "2026-11-03T00:00:00Z",
    });
    let read = census_sync(sync.as_object().unwrap_or(&Map::new()));
    assert_eq!(read.external_id, "9");
    assert_eq!(read.name, "accounts to Account");
    assert_eq!(tables(&read), ["warehouse.marts.accounts"]);
    let model = json!({
        "id": 10,
        "source_attributes": { "object": { "type": "Model", "name": "Active users" } },
    });
    let read = census_sync(model.as_object().unwrap_or(&Map::new()));
    assert_eq!(read.name, "");
    assert_eq!(
        read.upstream,
        Some(DashboardUpstream {
            datasets: vec![DashboardDataset {
                id: None,
                name: "Active users".to_string(),
                workspace: None,
                sources: Vec::new(),
            }],
            sources: Vec::new(),
        })
    );
}

#[tokio::test]
async fn census_reads_page_after_page_in_the_region_its_key_is_in() {
    let api = FakeApi::new(|request: &HttpRequest, asked| {
        let next = if asked == 0 { json!(2) } else { Value::Null };
        Ok(answer(
            200,
            &json!({
                "data": [{ "id": asked + 1, "label": format!("Sync {}", asked + 1) }],
                "pagination": { "next_page": next },
                "url": request.url,
            }),
        ))
    });
    let keys = credentials(json!({ "apiKey": "census", "region": "EU" }));
    let dashboards = read_census(&input("", &keys, api.as_ref()))
        .await
        .unwrap_or_default();
    assert_eq!(
        dashboards
            .iter()
            .map(|dashboard| dashboard.name.as_str())
            .collect::<Vec<_>>(),
        ["Sync 1", "Sync 2"]
    );
    let urls: Vec<String> = api.requests().iter().map(|r| r.url.clone()).collect();
    assert_eq!(
        urls,
        [
            "https://app-eu.getcensus.com/api/v1/syncs?page=1&per_page=100",
            "https://app-eu.getcensus.com/api/v1/syncs?page=2&per_page=100",
        ]
    );
}

#[test]
fn the_upstream_skips_unnamed_sources_and_keeps_each_named_one_once() {
    let unnamed = BiTableRef {
        schema: Some("public".to_string()),
        table: "orders".to_string(),
        ..BiTableRef::default()
    };
    assert_eq!(named_bi_table_source(&unnamed), None);
    assert_eq!(
        build_bi_dashboard_upstream(Vec::new(), Vec::new(), &[unnamed]),
        None
    );
    let snowflake = BiSource {
        kind: "Snowflake".to_string(),
        engine: Some("snowflake".to_string()),
        server: Some("acme.snowflakecomputing.com".to_string()),
        database: Some("ANALYTICS".to_string()),
        location: None,
    };
    let dataset = DashboardDataset {
        id: Some("superset:42".to_string()),
        name: "revenue".to_string(),
        workspace: Some("finance".to_string()),
        sources: vec![snowflake.clone(), snowflake.clone()],
    };
    assert_eq!(
        build_bi_dashboard_upstream(vec![dataset.clone()], Vec::new(), &[]),
        Some(DashboardUpstream {
            datasets: vec![DashboardDataset {
                sources: vec![snowflake.clone()],
                ..dataset
            }],
            sources: vec![snowflake],
        })
    );
}

#[tokio::test]
async fn a_refused_sign_in_says_which_tool_and_why() {
    let api = FakeApi::new(|_, _| Ok(answer(401, &json!({ "message": "Not authorized" }))));
    let keys = credentials(json!({ "username": "u", "password": "wrong" }));
    let read = read_superset(&input("https://superset.acme.com", &keys, api.as_ref())).await;
    assert_eq!(
        read.err().as_deref(),
        Some("Superset answered 401: Not authorized")
    );
    // A refusal that says nothing in JSON is quoted, its first 200 characters.
    let plain = FakeApi::new(|_, _| {
        Ok(ou_security_connectors::HttpResponse::new(
            502,
            "x".repeat(300),
            Default::default(),
        ))
    });
    let read = read_superset(&input("https://superset.acme.com", &keys, plain.as_ref())).await;
    assert_eq!(
        read.err(),
        Some(format!("Superset answered 502: {}", "x".repeat(200)))
    );
}

#[tokio::test]
async fn power_bi_is_refused_saying_this_server_does_not_read_it_yet() {
    let api = fake(&[]);
    let keys = credentials(json!({ "tenantId": "t", "clientId": "c", "clientSecret": "s" }));
    let read = read_bi_tool("Power BI", &input("", &keys, api.as_ref())).await;
    assert_eq!(read.err().as_deref(), Some(POWER_BI_NOT_READ));
    // Nothing was asked of Microsoft.
    assert!(api.requests().is_empty());
}

#[test]
fn a_warning_never_carries_the_credentials() {
    let credentials = json!({ "clientId": "id", "clientSecret": "s3cr3t-value" }).to_string();
    assert_eq!(
        warning_text(
            &[
                "Views were not read: s3cr3t-value refused.".to_string(),
                "Refreshes too.".to_string()
            ],
            &credentials,
        ),
        "Views were not read: **** refused. Refreshes too."
    );
    assert_eq!(warning_text(&[], ""), "");
}
