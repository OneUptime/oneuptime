//! Integration & twin (in-memory + PostgreSQL) tests for all 8
//! `POST /api/telemetry/topology/*` routes.
use crate::common;
use crate::common::{member_headers, send_json, user_headers, HttpResponse, TestResult};
use axum::http::{Method, StatusCode};
use axum::Router;
use chrono::{DateTime, Duration, Utc};
use ou_db_pg::{UserPermission, UserTenantAccessPermission};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::state::{
    InMemoryDataSourceExecutor, InMemoryHealthProbe, InMemoryOAuthProvider, PlatformConfig,
    PlatformDomainState, TopologyInventoryItemRecord, TopologyInventoryRelationshipRecord,
};
use ou_domain_platform::testing::TwinResult;
use ou_domain_platform::topology::iso_ms;
use ou_domain_platform::{build_router_without_probes, PlatformAuth};
use ou_runtime::{build_runtime_router, RuntimeState};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgPoolOptions;
use sqlx::{PgPool, Postgres, Transaction};
use std::sync::Arc;
use std::time::Duration as Span;
use tokio::task::JoinHandle;
use uuid::Uuid;

fn leak(value: String) -> &'static str {
    Box::leak(value.into_boxed_str())
}

fn fixed_now() -> DateTime<Utc> {
    DateTime::from_timestamp(1_770_000_000, 0).unwrap_or_else(Utc::now)
}

fn item(
    project_id: &str,
    entity_key: &str,
    entity_type: &str,
    display_name: Option<&str>,
    source: &str,
    last_seen_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
) -> TopologyInventoryItemRecord {
    TopologyInventoryItemRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        entity_key: entity_key.to_string(),
        entity_type: entity_type.to_string(),
        display_name: display_name.map(str::to_string),
        source: source.to_string(),
        first_seen_at: last_seen_at,
        last_seen_at,
        resource_type: None,
        resource_id: None,
        identifying_attributes: None,
        descriptive_attributes: None,
        is_archived: false,
        created_at,
    }
}

fn rel(
    project_id: &str,
    from_key: &str,
    to_key: &str,
    rel_type: &str,
    last_seen_at: Option<DateTime<Utc>>,
    created_at: DateTime<Utc>,
) -> TopologyInventoryRelationshipRecord {
    TopologyInventoryRelationshipRecord {
        id: Uuid::new_v4().to_string(),
        project_id: project_id.to_string(),
        from_entity_key: from_key.to_string(),
        to_entity_key: to_key.to_string(),
        relationship_type: rel_type.to_string(),
        call_count: None,
        error_count: None,
        avg_duration_ms: None,
        last_seen_at,
        created_at,
    }
}

async fn empty_project_returns_exact_v1_empty_states_across_all_endpoints() -> TwinResult {
    let (state, _store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);
    let router = common::router(Arc::clone(&state));
    let range_start = now - Duration::hours(1);
    let range_iso = iso_ms(range_start);

    // 1. Service Map
    let sm = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/service-map",
        &headers,
        &json!({ "rangeStart": range_iso }),
    )
    .await?;
    assert_eq!(sm.status, StatusCode::OK);
    let sm_body = sm.json()?;
    assert_eq!(sm_body["formatVersion"], 1);
    assert_eq!(sm_body["entities"], json!([]));
    assert_eq!(sm_body["dependencies"], json!([]));
    assert_eq!(sm_body["runsOn"], json!([]));
    assert_eq!(sm_body["entityTruncation"], Value::Null);
    assert_eq!(sm_body["dependencyTruncation"], Value::Null);

    // 2. Infrastructure
    let infra = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure",
        &headers,
        &json!({ "rangeStart": range_iso }),
    )
    .await?;
    assert_eq!(infra.status, StatusCode::OK);
    let infra_body = infra.json()?;
    assert_eq!(infra_body["formatVersion"], 1);
    assert_eq!(infra_body["nodes"], json!([]));
    assert_eq!(infra_body["services"], json!([]));
    assert_eq!(infra_body["placements"], json!([]));
    assert_eq!(infra_body["dependencies"], json!([]));
    assert_eq!(infra_body["collections"], json!([]));
    assert_eq!(
        infra_body["totals"],
        json!({ "resources": 0, "activeResources": 0 })
    );
    assert_eq!(infra_body["truncation"], Value::Null);
    assert_eq!(infra_body["dependencyTruncation"], Value::Null);

    // 3. Collection
    let col = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure/collection",
        &headers,
        &json!({
            "rangeStart": range_iso,
            "entityType": "network.device",
            "includeInactive": false
        }),
    )
    .await?;
    assert_eq!(col.status, StatusCode::OK);
    let col_body = col.json()?;
    assert_eq!(col_body["formatVersion"], 1);
    assert_eq!(col_body["entityType"], "network.device");
    assert_eq!(col_body["total"], 0);
    assert_eq!(col_body["items"], json!([]));
    assert_eq!(col_body["nextCursor"], Value::Null);

    // 4. Collection Search
    let search = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure/collection-search",
        &headers,
        &json!({
            "rangeStart": range_iso,
            "includeInactive": true,
            "types": [{ "entityType": "network.device", "nameTerms": ["core"] }]
        }),
    )
    .await?;
    assert_eq!(search.status, StatusCode::OK);
    assert_eq!(search.json()?["matches"], json!([]));

    // 5. Entity (ranged)
    let ent = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity",
        &headers,
        &json!({ "rangeStart": range_iso, "entityKey": "missing" }),
    )
    .await?;
    assert_eq!(ent.status, StatusCode::OK);
    let ent_body = ent.json()?;
    assert_eq!(ent_body["formatVersion"], 1);
    assert_eq!(ent_body["entity"], Value::Null);
    assert_eq!(ent_body["isScanLimited"], Value::Bool(false));
    assert_eq!(ent_body["sections"]["calls"]["total"], 0);

    // 6. Entity Connections (ranged)
    let conn = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/connections",
        &headers,
        &json!({
            "rangeStart": range_iso,
            "entityKey": "missing",
            "section": "calls",
            "offset": 0
        }),
    )
    .await?;
    assert_eq!(conn.status, StatusCode::OK);
    let conn_body = conn.json()?;
    assert_eq!(conn_body["section"], "calls");
    assert_eq!(conn_body["connections"]["rows"], json!([]));

    // 7. Entity All-Time (no rangeStart echoed)
    let all_time = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/all-time",
        &headers,
        &json!({ "entityKey": "missing" }),
    )
    .await?;
    assert_eq!(all_time.status, StatusCode::OK);
    let at_body = all_time.json()?;
    assert_eq!(at_body["formatVersion"], 1);
    assert!(at_body.get("rangeStart").is_none());
    assert_eq!(at_body["entity"], Value::Null);

    // 8. Entity All-Time Connections (no rangeStart echoed)
    let at_conn = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/all-time/connections",
        &headers,
        &json!({ "entityKey": "missing", "section": "related", "offset": 0 }),
    )
    .await?;
    assert_eq!(at_conn.status, StatusCode::OK);
    let atc_body = at_conn.json()?;
    assert!(atc_body.get("rangeStart").is_none());
    assert_eq!(atc_body["section"], "related");
    assert_eq!(atc_body["connections"]["rows"], json!([]));

    Ok(())
}

async fn service_map_computes_entities_filtered_attributes_dependencies_and_runs_on() -> TwinResult
{
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let range_start = now - Duration::hours(1);
    let in_range = now - Duration::minutes(10);
    let stale = now - Duration::hours(3);

    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);

    let mut svc_api = item(
        project,
        "svc:api",
        "service",
        Some("API"),
        "discovered",
        Some(in_range),
        now - Duration::days(2),
    );
    let mut desc = Map::new();
    desc.insert("telemetry.sdk.language".to_string(), json!("rust"));
    desc.insert("ignored.extra".to_string(), json!("drop-me"));
    desc.insert("db.system.name".to_string(), json!(123)); // non-string must be dropped
    svc_api.descriptive_attributes = Some(desc);
    store.seed_inventory_item(svc_api).await?;

    let mut db = item(
        project,
        "db:orders",
        "database",
        Some("Orders DB"),
        "discovered",
        Some(in_range),
        now - Duration::days(2),
    );
    let mut ident = Map::new();
    ident.insert("db.system.name".to_string(), json!("postgresql"));
    db.identifying_attributes = Some(ident);
    store.seed_inventory_item(db).await?;

    // Active pod and stale pod that svc:api runs on.
    store
        .seed_inventory_item(item(
            project,
            "pod:1",
            "k8s.pod",
            Some("api-pod-1"),
            "discovered",
            Some(in_range),
            now - Duration::days(1),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "pod:2",
            "k8s.pod",
            Some("api-pod-2"),
            "discovered",
            Some(stale),
            now - Duration::days(1),
        ))
        .await?;

    // Archived service must be excluded.
    let mut archived_svc = item(
        project,
        "svc:archived",
        "service",
        Some("Old"),
        "discovered",
        Some(in_range),
        now - Duration::days(5),
    );
    archived_svc.is_archived = true;
    store.seed_inventory_item(archived_svc).await?;

    // Dependency svc:api -> db:orders + self-loop (must be excluded) + stale dep (excluded).
    let mut dep = rel(
        project,
        "svc:api",
        "db:orders",
        "depends-on",
        Some(in_range),
        in_range,
    );
    dep.call_count = Some(42);
    dep.error_count = Some(1);
    dep.avg_duration_ms = Some(15);
    store.seed_inventory_relationship(dep).await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:api",
            "svc:api",
            "depends-on",
            Some(in_range),
            in_range,
        ))
        .await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:api",
            "db:stale",
            "depends-on",
            Some(stale),
            stale,
        ))
        .await?;

    // Placements onto both pods.
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:api",
            "pod:1",
            "runs-on",
            Some(in_range),
            in_range,
        ))
        .await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:api",
            "pod:2",
            "runs-on",
            Some(in_range),
            in_range,
        ))
        .await?;

    let router = common::router(Arc::clone(&state));
    let resp = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/service-map",
        &headers,
        &json!({ "rangeStart": iso_ms(range_start) }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;

    let entities = body["entities"]
        .as_array()
        .ok_or("entities must be array")?;
    assert_eq!(entities.len(), 2);
    assert_eq!(entities[0]["key"], "svc:api");
    assert_eq!(
        entities[0]["descriptiveAttributes"],
        json!({ "telemetry.sdk.language": "rust" })
    );
    assert!(entities[0].get("identifyingAttributes").is_none());
    assert_eq!(entities[1]["key"], "db:orders");
    assert_eq!(
        entities[1]["identifyingAttributes"],
        json!({ "db.system.name": "postgresql" })
    );

    assert_eq!(
        body["dependencies"],
        json!([{
            "from": "svc:api",
            "to": "db:orders",
            "callCount": 42,
            "errorCount": 1,
            "avgDurationMs": 15,
        }])
    );
    assert_eq!(
        body["runsOn"],
        json!([{
            "service": "svc:api",
            "type": "k8s.pod",
            "active": 1,
            "total": 2,
        }])
    );

    Ok(())
}

async fn infrastructure_computes_nesting_priority_active_parent_fallback_and_traffic() -> TwinResult
{
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let range_start = now - Duration::hours(1);
    let in_range = now - Duration::minutes(5);
    let stale = now - Duration::hours(5);

    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);

    // Active cluster + inactive node + active pod that has:
    //   - runs-on (priority 2) -> inactive node
    //   - member-of (priority 1) -> active cluster
    // So overall parent = node (higher priority), activeParent = cluster (fallback!).
    store
        .seed_inventory_item(item(
            project,
            "cluster:1",
            "k8s.cluster",
            Some("prod-cluster"),
            "discovered",
            Some(in_range),
            now - Duration::days(3),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "node:1",
            "k8s.node",
            Some("worker-1"),
            "discovered",
            Some(stale),
            now - Duration::days(3),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "pod:1",
            "k8s.pod",
            Some("web-pod"),
            "discovered",
            Some(in_range),
            now - Duration::days(2),
        ))
        .await?;

    // Two placed services with traffic between them.
    store
        .seed_inventory_item(item(
            project,
            "svc:a",
            "service",
            Some("Service A"),
            "discovered",
            Some(in_range),
            now - Duration::days(2),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "svc:b",
            "service",
            Some("Service B"),
            "discovered",
            Some(in_range),
            now - Duration::days(2),
        ))
        .await?;

    store
        .seed_inventory_relationship(rel(
            project,
            "pod:1",
            "node:1",
            "runs-on",
            Some(in_range),
            in_range,
        ))
        .await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "pod:1",
            "cluster:1",
            "member-of",
            Some(in_range),
            in_range,
        ))
        .await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:a",
            "pod:1",
            "runs-on",
            Some(in_range),
            in_range,
        ))
        .await?;
    store
        .seed_inventory_relationship(rel(
            project,
            "svc:b",
            "cluster:1",
            "hosted-on",
            Some(in_range),
            in_range,
        ))
        .await?;
    let mut call = rel(
        project,
        "svc:a",
        "svc:b",
        "depends-on",
        Some(in_range),
        in_range,
    );
    call.call_count = Some(10);
    store.seed_inventory_relationship(call).await?;

    let router = common::router(Arc::clone(&state));
    let resp = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure",
        &headers,
        &json!({ "rangeStart": iso_ms(range_start) }),
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    let body = resp.json()?;

    // Ordered by (type, key): 0 = k8s.cluster (cluster:1), 1 = k8s.node (node:1), 2 = k8s.pod (pod:1)
    let nodes = body["nodes"].as_array().ok_or("nodes must be array")?;
    assert_eq!(nodes.len(), 3);
    assert_eq!(nodes[0]["key"], "cluster:1");
    assert_eq!(nodes[1]["key"], "node:1");
    assert_eq!(nodes[2]["key"], "pod:1");
    assert_eq!(nodes[2]["parent"], 1);
    assert_eq!(nodes[2]["parentVia"], "runs-on");
    assert_eq!(nodes[2]["activeParent"], 0);
    assert_eq!(nodes[2]["activeParentVia"], "member-of");

    assert_eq!(
        body["totals"],
        json!({ "resources": 3, "activeResources": 2 })
    );
    assert_eq!(body["placements"], json!([[0, 2], [1, 0]]));
    assert_eq!(
        body["dependencies"],
        json!([{
            "from": 0,
            "to": 1,
            "callCount": 10,
            "errorCount": null,
            "avgDurationMs": null,
        }])
    );

    Ok(())
}

async fn infrastructure_collection_pages_filters_and_searches() -> TwinResult {
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let range_start = now - Duration::hours(1);
    let in_range = now - Duration::minutes(10);
    let stale = now - Duration::hours(4);

    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);

    // Flat network devices: two active (one inventory source with stale lastSeenAt -> still active!)
    // and one inactive discovered device.
    store
        .seed_inventory_item(item(
            project,
            "net:1",
            "network.device",
            Some("Core_100% Switch A"),
            "discovered",
            Some(in_range),
            now - Duration::days(2),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "net:2",
            "network.device",
            Some("Core_100% Switch B"),
            "inventory",
            Some(stale),
            now - Duration::days(2),
        ))
        .await?;
    store
        .seed_inventory_item(item(
            project,
            "net:3",
            "network.device",
            Some("Core_100% Switch C"),
            "discovered",
            Some(stale),
            now - Duration::days(2),
        ))
        .await?;

    let router = common::router(Arc::clone(&state));

    // Page 1 with limit=1 and LIKE metacharacters (`100%`) escaped literally, excluding inactive.
    let page1 = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure/collection",
        &headers,
        &json!({
            "rangeStart": iso_ms(range_start),
            "entityType": "network.device",
            "includeInactive": false,
            "nameTerms": ["core_100%"],
            "limit": 1
        }),
    )
    .await?
    .json()?;
    assert_eq!(page1["total"], 2);
    assert_eq!(page1["items"].as_array().map(Vec::len), Some(1));
    assert_eq!(page1["items"][0]["key"], "net:1");
    let cursor = page1["nextCursor"].clone();
    assert!(!cursor.is_null());

    // Page 2 using cursor returns net:2 and nextCursor = null.
    let page2 = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure/collection",
        &headers,
        &json!({
            "rangeStart": iso_ms(range_start),
            "entityType": "network.device",
            "includeInactive": false,
            "nameTerms": ["core_100%"],
            "cursor": cursor,
            "limit": 1
        }),
    )
    .await?
    .json()?;
    assert_eq!(page2["total"], 2);
    assert_eq!(page2["items"][0]["key"], "net:2");
    assert_eq!(page2["nextCursor"], Value::Null);

    // Collection search across two types returns only non-zero matches.
    let search = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/infrastructure/collection-search",
        &headers,
        &json!({
            "rangeStart": iso_ms(range_start),
            "includeInactive": true,
            "types": [
                { "entityType": "cloud.resource", "nameTerms": ["switch"] },
                { "entityType": "network.device", "nameTerms": ["switch"] }
            ]
        }),
    )
    .await?
    .json()?;
    assert_eq!(
        search["matches"],
        json!([{ "entityType": "network.device", "count": 3 }])
    );

    Ok(())
}

async fn entity_and_all_time_endpoints_classify_paginate_and_include_archived() -> TwinResult {
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let range_start = now - Duration::hours(1);
    let in_range = now - Duration::minutes(5);
    let very_old = now - Duration::days(60);

    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);

    let svc = item(
        project,
        "svc:checkout",
        "service",
        Some("Checkout"),
        "discovered",
        Some(in_range),
        now - Duration::days(10),
    );
    let db = item(
        project,
        "db:main",
        "database",
        Some("Main DB"),
        "discovered",
        Some(in_range),
        now - Duration::days(10),
    );
    let mut archived_target = item(
        project,
        "svc:legacy",
        "service",
        Some("Legacy"),
        "manual",
        None,
        now - Duration::days(100),
    );
    archived_target.is_archived = true;
    let pod = item(
        project,
        "pod:checkout-1",
        "k8s.pod",
        Some("checkout-pod"),
        "discovered",
        Some(in_range),
        now - Duration::days(1),
    );

    let archived_target_id = archived_target.id.clone();
    let db_id = db.id.clone();
    store.seed_inventory_item(svc).await?;
    store.seed_inventory_item(db).await?;
    store.seed_inventory_item(archived_target).await?;
    store.seed_inventory_item(pod).await?;

    // In-range outbound call to known DB (callCount = 100) + in-range outbound call to unknown key (callCount = 50).
    let mut r1 = rel(
        project,
        "svc:checkout",
        "db:main",
        "depends-on",
        Some(in_range),
        in_range,
    );
    r1.call_count = Some(100);
    let mut r2 = rel(
        project,
        "svc:checkout",
        "ext:gone",
        "depends-on",
        Some(in_range),
        in_range,
    );
    r2.call_count = Some(50);
    // Very old call to archived service (only visible on all-time endpoints!).
    let mut r_old = rel(
        project,
        "svc:checkout",
        "svc:legacy",
        "depends-on",
        Some(very_old),
        very_old,
    );
    r_old.call_count = Some(25);
    // Service placement -> runsOn section.
    let r_pod = rel(
        project,
        "svc:checkout",
        "pod:checkout-1",
        "runs-on",
        Some(in_range),
        in_range,
    );

    store.seed_inventory_relationship(r1).await?;
    store.seed_inventory_relationship(r2).await?;
    store.seed_inventory_relationship(r_old).await?;
    store.seed_inventory_relationship(r_pod).await?;

    let router = common::router(Arc::clone(&state));

    // Ranged entity: sees 2 calls (1 unknown), 1 runsOn, NO otherId field.
    let ent = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity",
        &headers,
        &json!({ "rangeStart": iso_ms(range_start), "entityKey": "svc:checkout" }),
    )
    .await?
    .json()?;
    assert_eq!(ent["entity"]["key"], "svc:checkout");
    assert_eq!(ent["sections"]["calls"]["total"], 2);
    assert_eq!(ent["sections"]["calls"]["unknownTotal"], 1);
    assert_eq!(ent["sections"]["calls"]["rows"][0]["otherKey"], "db:main");
    assert_eq!(ent["sections"]["calls"]["rows"][0]["otherKnown"], true);
    assert!(ent["sections"]["calls"]["rows"][0].get("otherId").is_none());
    assert_eq!(ent["sections"]["calls"]["rows"][1]["otherKey"], "ext:gone");
    assert_eq!(ent["sections"]["calls"]["rows"][1]["otherKnown"], false);
    assert_eq!(ent["sections"]["runsOn"]["total"], 1);
    assert_eq!(
        ent["sections"]["runsOn"]["rows"][0]["otherKey"],
        "pod:checkout-1"
    );

    // Ranged entity connections pagination (offset=0, limit=1 -> nextOffset=1).
    let page1 = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/connections",
        &headers,
        &json!({
            "rangeStart": iso_ms(range_start),
            "entityKey": "svc:checkout",
            "section": "calls",
            "offset": 0,
            "limit": 1
        }),
    )
    .await?
    .json()?;
    assert_eq!(
        page1["connections"]["rows"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(page1["connections"]["rows"][0]["otherKey"], "db:main");
    assert_eq!(page1["connections"]["nextOffset"], 1);

    // All-time entity: sees all 3 calls including the 60-day-old call to archived `svc:legacy`,
    // carries `otherId`, and omits `rangeStart`.
    let at = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/all-time",
        &headers,
        &json!({ "entityKey": "svc:checkout" }),
    )
    .await?
    .json()?;
    assert!(at.get("rangeStart").is_none());
    assert_eq!(at["sections"]["calls"]["total"], 3);
    assert_eq!(at["sections"]["calls"]["unknownTotal"], 1);
    assert_eq!(at["sections"]["calls"]["rows"][0]["otherId"], db_id);
    assert_eq!(at["sections"]["calls"]["rows"][1]["otherId"], Value::Null);
    assert_eq!(at["sections"]["calls"]["rows"][2]["otherKey"], "svc:legacy");
    assert_eq!(
        at["sections"]["calls"]["rows"][2]["otherKnown"],
        Value::Bool(true)
    );
    assert_eq!(
        at["sections"]["calls"]["rows"][2]["otherId"],
        archived_target_id
    );

    // All-time entity connections pagination (offset=2, limit=5 -> returns archived target, nextOffset=null).
    let at_page = send_json(
        &router,
        Method::POST,
        "/api/telemetry/topology/entity/all-time/connections",
        &headers,
        &json!({
            "entityKey": "svc:checkout",
            "section": "calls",
            "offset": 2,
            "limit": 5
        }),
    )
    .await?
    .json()?;
    assert!(at_page.get("rangeStart").is_none());
    assert_eq!(
        at_page["connections"]["rows"].as_array().map(Vec::len),
        Some(1)
    );
    assert_eq!(at_page["connections"]["rows"][0]["otherKey"], "svc:legacy");
    assert_eq!(at_page["connections"]["nextOffset"], Value::Null);

    Ok(())
}

/// What `connections` say of their calls, each beside the other end, which `end` names.
fn figures_of(connections: &Value, end: &str) -> Vec<Value> {
    let connections = connections.as_array().map(Vec::as_slice);
    connections
        .unwrap_or_default()
        .iter()
        .map(|one| {
            json!([
                one[end],
                one["callCount"],
                one["errorCount"],
                one["avgDurationMs"]
            ])
        })
        .collect()
}

/// The figures of the maps and of their drawers are those of the latest fifteen minutes. A
/// connection without calls in them is still one of the range, and has none.
async fn a_connection_without_calls_in_the_latest_minutes_has_no_figures() -> TwinResult {
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let project = leak(Uuid::new_v4().to_string());
    let headers = user_headers(leak(Uuid::new_v4().to_string()), project);
    let yesterday = now - Duration::days(1);

    for (key, kind) in [
        ("svc:cart", "service"),
        ("svc:nightly", "service"),
        ("svc:shop", "service"),
        ("host:1", "host"),
        ("host:2", "host"),
    ] {
        let seen = Some(now);
        let one = item(project, key, kind, Some(key), "discovered", seen, yesterday);
        store.seed_inventory_item(one).await?;
    }
    for (service, host) in [
        ("svc:shop", "host:1"),
        ("svc:cart", "host:2"),
        ("svc:nightly", "host:2"),
    ] {
        let runs_on = rel(project, service, host, "runs-on", Some(now), yesterday);
        store.seed_inventory_relationship(runs_on).await?;
    }
    for (callee, minutes, calls) in [("svc:cart", 15, 10), ("svc:nightly", 16, 500)] {
        let counted = now - Duration::minutes(minutes);
        let first_seen = yesterday - Duration::minutes(minutes);
        let mut call = rel(
            project,
            "svc:shop",
            callee,
            "depends-on",
            Some(counted),
            first_seen,
        );
        call.call_count = Some(calls);
        call.error_count = Some(calls / 10);
        call.avg_duration_ms = Some(20);
        store.seed_inventory_relationship(call).await?;
    }

    let router = &common::router(Arc::clone(&state));
    let headers = &headers;
    let ask = |route: &'static str, question: Value| async move {
        let path = format!("/api/telemetry/topology/{route}");
        let answer = send_json(router, Method::POST, &path, headers, &question).await?;
        assert_eq!(answer.status, StatusCode::OK, "{route}: {}", answer.text()?);
        answer.json()
    };
    let since = iso_ms(yesterday);

    let map = ask("service-map", json!({ "rangeStart": since })).await?;
    let latest = vec![
        json!(["svc:cart", 10, 1, 20]),
        json!(["svc:nightly", null, null, null]),
    ];
    assert_eq!(figures_of(&map["dependencies"], "to"), latest);

    let infrastructure = ask("infrastructure", json!({ "rangeStart": since })).await?;
    assert_eq!(
        figures_of(&infrastructure["dependencies"], "to"),
        [json!([0, 10, 1, 20]), json!([1, null, null, null])]
    );

    // The busiest first: the calls of last night are not those of the latest minutes.
    let shop = json!({ "entityKey": "svc:shop", "rangeStart": since });
    let drawer = ask("entity", shop).await?;
    let calls = &drawer["sections"]["calls"];
    assert_eq!(figures_of(&calls["rows"], "otherKey"), latest);
    assert_eq!(calls["total"], 2);
    let page = json!({
        "entityKey": "svc:shop", "rangeStart": since, "section": "calls", "offset": 1, "limit": 5,
    });
    let page = ask("entity/connections", page).await?;
    assert_eq!(
        figures_of(&page["connections"]["rows"], "otherKey"),
        latest[1..]
    );

    // An item's page has no window: it says when each connection was last seen.
    let ever = ask("entity/all-time", json!({ "entityKey": "svc:shop" })).await?;
    assert_eq!(
        figures_of(&ever["sections"]["calls"]["rows"], "otherKey"),
        [
            json!(["svc:nightly", 500, 50, 20]),
            json!(["svc:cart", 10, 1, 20])
        ]
    );
    Ok(())
}

const SERVICE_MAP: &str = "/api/telemetry/topology/service-map";

/// The names of the services on the map `answer` holds, in the alphabet's order.
fn services_of(answer: &HttpResponse) -> TestResult<Vec<String>> {
    assert_eq!(answer.status, StatusCode::OK, "{}", answer.text()?);
    let map = answer.json()?;
    let entities = map["entities"].as_array().ok_or("no entities")?;
    let mut names: Vec<String> = entities
        .iter()
        .filter_map(|entity| entity["name"].as_str().map(str::to_string))
        .collect();
    names.sort();
    Ok(names)
}

async fn a_map_is_kept_for_a_minute_for_all_who_may_see_it() -> TwinResult {
    let (state, store) = common::twin_platform();
    let now = fixed_now();
    state.config.set_now(Some(now));
    let router = common::router(state);
    let project = leak(Uuid::new_v4().to_string());
    let seen_at = now - Duration::minutes(10);
    let service = |name: &str| {
        item(
            project,
            name,
            "service",
            Some(name),
            "discovered",
            Some(seen_at),
            seen_at,
        )
    };
    let person = || user_headers(leak(Uuid::new_v4().to_string()), project);
    let since = |hours: i64| json!({ "rangeStart": iso_ms(now - Duration::hours(hours)) });

    store.seed_inventory_item(service("Checkout")).await?;
    let first = send_json(&router, Method::POST, SERVICE_MAP, &person(), &since(1)).await?;
    assert_eq!(services_of(&first)?, ["Checkout"]);
    assert_eq!(first.header("content-type"), Some("application/json"));

    // Somebody else gets the same answer; another range is another map.
    store.seed_inventory_item(service("Orders")).await?;
    let second = send_json(&router, Method::POST, SERVICE_MAP, &person(), &since(1)).await?;
    assert_eq!(second.body, first.body);
    let wider = send_json(&router, Method::POST, SERVICE_MAP, &person(), &since(2)).await?;
    assert_eq!(services_of(&wider)?, ["Checkout", "Orders"]);

    // Who may not read the inventory gets none, kept or not.
    let another = leak(Uuid::new_v4().to_string());
    let without = member_headers(another, project, "ReadAllOperationalResources");
    let refused = send_json(&router, Method::POST, SERVICE_MAP, &without, &since(1)).await?;
    assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Refreshed, it is read again, for everybody.
    let mut refresh = since(1);
    refresh["fresh"] = json!(true);
    let refreshed = send_json(&router, Method::POST, SERVICE_MAP, &person(), &refresh).await?;
    assert_eq!(services_of(&refreshed)?, ["Checkout", "Orders"]);
    let after = send_json(&router, Method::POST, SERVICE_MAP, &person(), &since(1)).await?;
    assert_eq!(after.body, refreshed.body);
    Ok(())
}

/// A server over `pool`, as one that people reach: a request of theirs ends with its client only
/// where it says so.
fn server_over(pool: &PgPool) -> (Arc<PlatformDomainState>, Router) {
    let config = PlatformConfig::default();
    let store = PgPlatformStore::new(pool.clone(), &config);
    let state = Arc::new(PlatformDomainState::with_components(
        config,
        Arc::new(store),
        Arc::new(InMemoryDataSourceExecutor::default()),
        Arc::new(InMemoryOAuthProvider),
        Arc::new(InMemoryHealthProbe::default()),
    ));
    let runtime = RuntimeState::new("api", "OneUptime", "18.8.0", "sha");
    runtime.gate().open();
    let routes =
        build_router_without_probes(Arc::clone(&state), PlatformAuth::new(common::resolver()));
    (state, build_runtime_router(runtime, routes))
}

/// The inventory of a server's database, locked over a connection that is not the server's: until
/// it is let go, every read of it waits, and holds its connection.
struct LockedInventory {
    aside: PgPool,
    lock: Transaction<'static, Postgres>,
}

impl LockedInventory {
    async fn of(pool: &PgPool) -> TestResult<Self> {
        let aside = PgPoolOptions::new()
            .max_connections(2)
            .connect_with((*pool.connect_options()).clone())
            .await?;
        let mut lock = aside.begin().await?;
        sqlx::query(r#"LOCK TABLE "InventoryItem" IN ACCESS EXCLUSIVE MODE"#)
            .execute(&mut *lock)
            .await?;
        Ok(Self { aside, lock })
    }

    /// Returns once a read waits for it, and what else was asked by then has its turn or waits.
    async fn until_waited_for(&self) -> TestResult {
        for _ in 0..200 {
            let is_waited_for: bool = sqlx::query_scalar(
                r#"SELECT EXISTS (
                       SELECT 1 FROM pg_locks
                       WHERE NOT granted AND relation = '"InventoryItem"'::regclass
                         AND database = (SELECT oid FROM pg_database WHERE datname = current_database())
                   )"#,
            )
            .fetch_one(&self.aside)
            .await?;
            tokio::time::sleep(Span::from_millis(100)).await;
            if is_waited_for {
                return Ok(());
            }
        }
        Err("nobody reads the inventory".into())
    }

    async fn let_go(self) -> TestResult {
        self.lock.rollback().await?;
        self.aside.close().await;
        Ok(())
    }
}

/// Asks for `path` in a task of its own; its client leaves when that is aborted.
fn ask(
    router: &Router,
    path: &'static str,
    headers: &[(&'static str, &'static str)],
    body: Value,
) -> JoinHandle<TestResult<HttpResponse>> {
    let (router, headers) = (router.clone(), headers.to_vec());
    tokio::spawn(async move { send_json(&router, Method::POST, path, &headers, &body).await })
}

/// The session of the owner of a project of their own.
fn somebody() -> Vec<(&'static str, &'static str)> {
    let [person, project] = [(); 2].map(|()| leak(Uuid::new_v4().to_string()));
    user_headers(person, project)
}

#[tokio::test]
async fn another_request_reads_the_database_while_topology_reads_wait() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (state, router) = server_over(&pool);
    let inventory = LockedInventory::of(&pool).await?;
    // The maps of twice as many projects as the server has connections.
    let range = json!({ "rangeStart": iso_ms(Utc::now() - Duration::hours(1)) });
    let maps: Vec<_> = (0..2 * pool.options().get_max_connections())
        .map(|_| ask(&router, SERVICE_MAP, &somebody(), range.clone()))
        .collect();
    inventory.until_waited_for().await?;

    let other = state.store.find_short_link("a1b2c3d4");
    let found = tokio::time::timeout(Span::from_secs(10), other).await??;
    assert!(found.is_none());
    assert!(maps.iter().all(|map| !map.is_finished()));

    inventory.let_go().await?;
    for map in maps {
        assert_eq!(services_of(&map.await??)?, [""; 0]);
    }
    Ok(())
}

#[tokio::test]
async fn a_project_that_has_too_many_reads_waiting_is_told_to_try_again() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let (_state, router) = server_over(&pool);
    let inventory = LockedInventory::of(&pool).await?;
    let project = somebody();
    let range_start = iso_ms(Utc::now() - Duration::hours(1));
    let open_drawer = |number: usize| {
        let entity = json!({ "rangeStart": range_start, "entityKey": format!("svc:{number}") });
        ask(&router, "/api/telemetry/topology/entity", &project, entity)
    };
    // One is read, and as many wait as may of one project.
    let mut drawers: Vec<_> = (0..17).map(open_drawer).collect();
    inventory.until_waited_for().await?;
    let refused = open_drawer(17).await??;
    assert_eq!(refused.status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.header("retry-after"), Some("5"));
    assert_eq!(
        refused.json()?,
        json!({ "error": "The topology service is busy. Try again in a moment." })
    );

    // Another project may wait all the same, and so may this one once somebody has left.
    drawers.push(ask(
        &router,
        SERVICE_MAP,
        &somebody(),
        json!({ "rangeStart": range_start }),
    ));
    let gone = drawers.remove(16);
    gone.abort();
    assert!(gone.await.is_err());
    tokio::time::sleep(Span::from_millis(100)).await;
    drawers.push(open_drawer(18));
    tokio::time::sleep(Span::from_millis(100)).await;
    assert!(drawers.iter().all(|drawer| !drawer.is_finished()));

    inventory.let_go().await?;
    for drawer in drawers {
        assert_eq!(drawer.await??.status, StatusCode::OK);
    }
    Ok(())
}

/// A shop: its services Checkout and Search call each other, and each carries a label of its own,
/// as its hosts do. Ledger and Orders belong to no resource.
const SHOP: &str = "5a000000-0000-4000-8000-000000000001";
const PAYMENTS: &str = "5a000000-0000-4000-8000-000000000002";
const SHOP_ROWS: &str = r#"
    INSERT INTO "Project" ("_id", version, name, slug)
    VALUES ('5a000000-0000-4000-8000-000000000001', 1, 'Shop', 'shop');
    INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
    VALUES ('5a000000-0000-4000-8000-000000000002', 1, '5a000000-0000-4000-8000-000000000001', 'Payments', 'payments', '#0000ff'),
           ('5a000000-0000-4000-8000-000000000003', 1, '5a000000-0000-4000-8000-000000000001', 'Search', 'search', '#00ff00');
    INSERT INTO "Service" ("_id", version, "projectId", name, slug)
    VALUES ('5a000000-0000-4000-8000-000000000004', 1, '5a000000-0000-4000-8000-000000000001', 'checkout', 'checkout'),
           ('5a000000-0000-4000-8000-000000000005', 1, '5a000000-0000-4000-8000-000000000001', 'search', 'search');
    INSERT INTO "ServiceLabel" ("serviceId", "labelId")
    VALUES ('5a000000-0000-4000-8000-000000000004', '5a000000-0000-4000-8000-000000000002'),
           ('5a000000-0000-4000-8000-000000000005', '5a000000-0000-4000-8000-000000000003');
    INSERT INTO "Host" ("_id", version, "projectId", name, slug, "hostIdentifier")
    VALUES ('5a000000-0000-4000-8000-000000000006', 1, '5a000000-0000-4000-8000-000000000001', 'pay-1', 'pay-1', 'pay-1'),
           ('5a000000-0000-4000-8000-000000000007', 1, '5a000000-0000-4000-8000-000000000001', 'search-1', 'search-1', 'search-1');
    INSERT INTO "HostLabel" ("hostId", "labelId")
    VALUES ('5a000000-0000-4000-8000-000000000006', '5a000000-0000-4000-8000-000000000002'),
           ('5a000000-0000-4000-8000-000000000007', '5a000000-0000-4000-8000-000000000003');
    INSERT INTO "InventoryItem" (version, "projectId", "entityKey", "entityType", "displayName", "resourceId", "isArchived", "createdAt", "lastSeenAt")
    SELECT 1, '5a000000-0000-4000-8000-000000000001', key, type, name, resource::uuid, archived, now() - days * interval '1 day', now() - interval '5 minutes'
    FROM (VALUES
        ('svc:checkout', 'service', 'Checkout', '5a000000-0000-4000-8000-000000000004', false, 2),
        ('svc:search', 'service', 'Search', '5a000000-0000-4000-8000-000000000005', false, 2),
        ('svc:old-search', 'service', 'Old search', '5a000000-0000-4000-8000-000000000005', true, 90),
        ('svc:ledger', 'service', 'Ledger', NULL, false, 2),
        ('db:orders', 'database', 'Orders', NULL, false, 2),
        ('host:pay-1', 'host', 'pay-1', '5a000000-0000-4000-8000-000000000006', false, 2),
        ('host:search-1', 'host', 'search-1', '5a000000-0000-4000-8000-000000000007', false, 2),
        ('bucket:pay', 'cloud.resource', 'pay-bucket', '5a000000-0000-4000-8000-000000000006', false, 2),
        ('bucket:search', 'cloud.resource', 'search-bucket', '5a000000-0000-4000-8000-000000000007', false, 2),
        -- One machine that two sources tell of: the older item stands for both.
        ('host:shared', 'k8s.node', 'shared-node', '5a000000-0000-4000-8000-000000000007', false, 3),
        ('host:shared', 'host', 'shared-host', '5a000000-0000-4000-8000-000000000006', false, 1)
    ) AS item (key, type, name, resource, archived, days);
    INSERT INTO "InventoryItem" (version, "projectId", "entityKey", "entityType", "displayName", "resourceId", "lastSeenAt")
    SELECT 1, '5a000000-0000-4000-8000-000000000001', 'switch:' || n, 'network.device', 'switch-' || n, '5a000000-0000-4000-8000-000000000007', now()
    FROM generate_series(1, 1001) n;
    INSERT INTO "InventoryItemRelationship" (version, "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "lastSeenAt", "callCount")
    SELECT 1, '5a000000-0000-4000-8000-000000000001', source, target, type, now() - minutes * interval '1 minute', 1
    FROM (VALUES
        ('svc:checkout', 'svc:search', 'depends-on', 5),
        ('svc:search', 'svc:checkout', 'depends-on', 5),
        ('svc:ledger', 'svc:checkout', 'depends-on', 5),
        ('svc:checkout', 'db:orders', 'depends-on', 5),
        ('svc:checkout', 'api.example.com', 'depends-on', 5),
        ('svc:checkout', 'svc:old-search', 'depends-on', 90000),
        ('svc:checkout', 'host:pay-1', 'runs-on', 5),
        ('svc:checkout', 'host:search-1', 'runs-on', 5),
        ('svc:checkout', 'host:shared', 'runs-on', 5),
        ('svc:search', 'host:search-1', 'runs-on', 5)
    ) AS link (source, target, type, minutes);
"#;

type Session = Vec<(&'static str, &'static str)>;

/// Somebody of the shop holding `permissions`.
fn of_the_shop(permissions: Vec<UserPermission>) -> Session {
    let person = leak(Uuid::new_v4().to_string());
    let session = user_headers(person, SHOP);
    common::auth_resolver().set_user_tenant_permissions(
        person,
        SHOP,
        UserTenantAccessPermission {
            permissions,
            is_sso_sign_in_awaited: false,
        },
        Vec::new(),
    );
    session
}

/// The `field` of each of `list`, in the alphabet's order.
fn each(list: &Value, field: &str) -> Vec<String> {
    let list = list.as_array().map(Vec::as_slice).unwrap_or_default();
    let mut values: Vec<String> = list
        .iter()
        .filter_map(|one| one[field].as_str().map(str::to_string))
        .collect();
    values.sort();
    values
}

/// A drawer's sections: how many each has, and which.
fn sections_of(drawer: &Value) -> Value {
    let sections = ["calls", "calledBy", "runsOn", "related"].map(|name| {
        let section = &drawer["sections"][name];
        (
            name.to_string(),
            json!([section["total"], each(&section["rows"], "otherKey")]),
        )
    });
    Value::Object(sections.into_iter().collect())
}

/// What each route of Topology tells `session` of the shop, in names and numbers.
async fn told_of_the_shop(router: &Router, session: &Session) -> TestResult<Value> {
    let range_start = iso_ms(Utc::now() - Duration::hours(1));
    let ask = |route: &'static str, mut question: Value| {
        if !route.contains("all-time") {
            question["rangeStart"] = json!(range_start);
        }
        async move {
            let path = format!("/api/telemetry/topology/{route}");
            let answer = send_json(router, Method::POST, &path, session, &question).await?;
            assert_eq!(answer.status, StatusCode::OK, "{route}: {}", answer.text()?);
            answer.json()
        }
    };
    let map = ask("service-map", json!({})).await?;
    let infrastructure = ask("infrastructure", json!({})).await?;
    let buckets = json!({ "entityType": "cloud.resource", "includeInactive": false });
    let page = ask("infrastructure/collection", buckets).await?;
    let types = json!([
        { "entityType": "cloud.resource", "nameTerms": ["bucket"] },
        { "entityType": "network.device", "nameTerms": ["switch"] }
    ]);
    let search = ask(
        "infrastructure/collection-search",
        json!({ "types": types, "includeInactive": false }),
    )
    .await?;
    let checkout = json!({ "entityKey": "svc:checkout" });
    let calls_of_checkout =
        json!({ "entityKey": "svc:checkout", "section": "calls", "offset": 0, "limit": 25 });
    let drawer = ask("entity", checkout.clone()).await?;
    let connections = ask("entity/connections", calls_of_checkout.clone()).await?;
    let at_any_time = ask("entity/all-time", checkout).await?;
    let connections_at_any_time = ask("entity/all-time/connections", calls_of_checkout).await?;
    let search_drawer = ask("entity", json!({ "entityKey": "svc:search" })).await?;
    let placed = infrastructure["placements"].as_array().map(Vec::len);
    let between_placed = infrastructure["dependencies"].as_array().map(Vec::len);
    Ok(json!({
        "map": {
            "services": each(&map["entities"], "name"),
            "calls": each(&map["dependencies"], "to"),
            "runsOn": map["runsOn"],
        },
        "infrastructure": {
            "nodes": each(&infrastructure["nodes"], "name"),
            "services": each(&infrastructure["services"], "name"),
            "placements": placed,
            "calls": between_placed,
            "collections": each(&infrastructure["collections"], "type"),
            "resources": infrastructure["totals"]["resources"],
        },
        "buckets": [page["total"], each(&page["items"], "name")],
        "search": search["matches"],
        "checkout": [drawer["entity"]["name"], sections_of(&drawer)],
        "callsOfCheckout": connections["connections"]["total"],
        "checkoutAtAnyTime": [at_any_time["entity"]["name"], sections_of(&at_any_time)["calls"]],
        "callsOfCheckoutAtAnyTime": connections_at_any_time["connections"]["total"],
        "searchService": [search_drawer["entity"]["name"], sections_of(&search_drawer)],
    }))
}

/// A role that reaches some of the inventory is shown those items by each route: a resource it
/// does not reach is neither named, nor linked to, nor counted.
#[tokio::test]
async fn topology_shows_the_items_that_a_role_reaches() -> TestResult {
    let (_database, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    sqlx::raw_sql(SHOP_ROWS).execute(&pool).await?;
    let (_state, router) = server_over(&pool);
    let read = || UserPermission::allow("ReadTelemetryService");
    let of_all = of_the_shop(vec![read()]);
    let of_payments = of_the_shop(vec![read().with_labels([PAYMENTS])]);
    let of_all_but_payments = of_the_shop(vec![
        read(),
        UserPermission::block("ReadTelemetryService").with_labels([PAYMENTS]),
    ]);
    let nothing = json!([0, []]);
    let no_drawer = json!([null, { "calls": nothing, "calledBy": nothing, "runsOn": nothing, "related": nothing }]);
    let on_hosts = |service: &str, hosts: usize| json!({ "service": service, "type": "host", "active": hosts, "total": hosts });

    let everything = told_of_the_shop(&router, &of_all).await?;
    assert_eq!(
        everything,
        json!({
            "map": {
                "services": ["Checkout", "Ledger", "Orders", "Search"],
                "calls": ["api.example.com", "db:orders", "svc:checkout", "svc:checkout", "svc:search"],
                "runsOn": [
                    on_hosts("svc:checkout", 2),
                    { "service": "svc:checkout", "type": "k8s.node", "active": 1, "total": 1 },
                    on_hosts("svc:search", 1),
                ],
            },
            "infrastructure": {
                "nodes": ["pay-1", "pay-bucket", "search-1", "search-bucket", "shared-node"],
                "services": ["Checkout", "Ledger", "Search"],
                "placements": 4,
                "calls": 2,
                "collections": ["network.device"],
                "resources": 1006,
            },
            "buckets": [2, ["pay-bucket", "search-bucket"]],
            "search": [
                { "entityType": "cloud.resource", "count": 2 },
                { "entityType": "network.device", "count": 1001 },
            ],
            "checkout": ["Checkout", {
                "calls": [3, ["api.example.com", "db:orders", "svc:search"]],
                "calledBy": [2, ["svc:ledger", "svc:search"]],
                "runsOn": [3, ["host:pay-1", "host:search-1", "host:shared"]],
                "related": nothing,
            }],
            "callsOfCheckout": 3,
            "checkoutAtAnyTime": ["Checkout", [4, ["api.example.com", "db:orders", "svc:old-search", "svc:search"]]],
            "callsOfCheckoutAtAnyTime": 4,
            "searchService": ["Search", {
                "calls": [1, ["svc:checkout"]],
                "calledBy": [1, ["svc:checkout"]],
                "runsOn": [1, ["host:search-1"]],
                "related": nothing,
            }],
        })
    );
    assert_eq!(
        told_of_the_shop(&router, &of_payments).await?,
        json!({
            "map": {
                "services": ["Checkout", "Ledger", "Orders"],
                "calls": ["api.example.com", "db:orders", "svc:checkout"],
                "runsOn": [on_hosts("svc:checkout", 2)],
            },
            "infrastructure": {
                "nodes": ["pay-1", "pay-bucket", "shared-host"],
                "services": ["Checkout", "Ledger"],
                "placements": 2,
                "calls": 0,
                "collections": [],
                "resources": 3,
            },
            "buckets": [1, ["pay-bucket"]],
            "search": [{ "entityType": "cloud.resource", "count": 1 }],
            "checkout": ["Checkout", {
                "calls": [2, ["api.example.com", "db:orders"]],
                "calledBy": [1, ["svc:ledger"]],
                "runsOn": [2, ["host:pay-1", "host:shared"]],
                "related": nothing,
            }],
            "callsOfCheckout": 2,
            "checkoutAtAnyTime": ["Checkout", [2, ["api.example.com", "db:orders"]]],
            "callsOfCheckoutAtAnyTime": 2,
            "searchService": no_drawer,
        })
    );
    assert_eq!(
        told_of_the_shop(&router, &of_all_but_payments).await?,
        json!({
            "map": {
                "services": ["Ledger", "Search"],
                "calls": [],
                "runsOn": [on_hosts("svc:search", 1)],
            },
            "infrastructure": {
                "nodes": ["search-1", "search-bucket", "shared-node"],
                "services": ["Ledger", "Search"],
                "placements": 1,
                "calls": 0,
                "collections": ["network.device"],
                "resources": 1004,
            },
            "buckets": [1, ["search-bucket"]],
            "search": [
                { "entityType": "cloud.resource", "count": 1 },
                { "entityType": "network.device", "count": 1001 },
            ],
            "checkout": no_drawer,
            "callsOfCheckout": 0,
            "checkoutAtAnyTime": [null, nothing],
            "callsOfCheckoutAtAnyTime": 0,
            "searchService": ["Search", {
                "calls": nothing,
                "calledBy": nothing,
                "runsOn": [1, ["host:search-1"]],
                "related": nothing,
            }],
        })
    );

    // Neither map of theirs is kept for the others.
    assert_eq!(told_of_the_shop(&router, &of_all).await?, everything);
    Ok(())
}

ou_domain_platform::twin_tests!(
    a_connection_without_calls_in_the_latest_minutes_has_no_figures,
    a_map_is_kept_for_a_minute_for_all_who_may_see_it,
    empty_project_returns_exact_v1_empty_states_across_all_endpoints,
    service_map_computes_entities_filtered_attributes_dependencies_and_runs_on,
    infrastructure_computes_nesting_priority_active_parent_fallback_and_traffic,
    infrastructure_collection_pages_filters_and_searches,
    entity_and_all_time_endpoints_classify_paginate_and_include_archived,
);
