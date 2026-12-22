//! Integration & twin (in-memory + PostgreSQL) tests for all 8
//! `POST /api/telemetry/topology/*` routes.
use crate::common;
use crate::common::{send_json, user_headers};
use axum::http::{Method, StatusCode};
use chrono::{DateTime, Duration, Utc};
use ou_domain_platform::state::{TopologyInventoryItemRecord, TopologyInventoryRelationshipRecord};
use ou_domain_platform::testing::TwinResult;
use ou_domain_platform::topology::iso_ms;
use serde_json::{json, Map, Value};
use std::sync::Arc;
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

ou_domain_platform::twin_tests!(
    empty_project_returns_exact_v1_empty_states_across_all_endpoints,
    service_map_computes_entities_filtered_attributes_dependencies_and_runs_on,
    infrastructure_computes_nesting_priority_active_parent_fallback_and_traffic,
    infrastructure_collection_pages_filters_and_searches,
    entity_and_all_time_endpoints_classify_paginate_and_include_archived,
);
