use super::*;
use crate::pg_store::PgPlatformStore;
use crate::state::PlatformConfig;
use chrono::{Duration, TimeZone};
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_db_ch::{format_clickhouse_datetime, ClickHouseInsertSettings};
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{PgServiceConfig, SqlxPgExecutor, UserPermission, UserTenantAccessPermission};
use std::sync::Arc;

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error + Send + Sync>>;

fn make_service(pool: &PgPool) -> PgService {
    PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    )
}

fn member_with_perms(project_id: Uuid, perms: Vec<UserPermission>) -> InteractionProps {
    let project_str = project_id.to_string();
    let mut props = InteractionProps::for_user(Uuid::new_v4().to_string(), Some(&project_str));
    props.user_tenant_access_permission.insert(
        project_str,
        UserTenantAccessPermission {
            permissions: perms,
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

async fn insert_ch_row(ch: &ClickHouseClient, table_name: &str, row: &Value) -> TestResult {
    let body = format!("{row}\n");
    let settings = ClickHouseInsertSettings::default().synchronous();
    ch.insert_json_each_row_bytes_with_settings(table_name, body.as_bytes(), &settings)
        .await?;
    Ok(())
}

#[test]
fn owner_table_spec_pick_last_change_peers_exposure_and_edge_activity_cover_all_branches() {
    // 1. owner_table_spec for all 12 SecurityConnectionKind variants
    let expected_some = [
        (SecurityConnectionKind::Service, "serviceId"),
        (SecurityConnectionKind::Host, "hostId"),
        (
            SecurityConnectionKind::KubernetesCluster,
            "kubernetesClusterId",
        ),
        (SecurityConnectionKind::OpenStackCloud, "openStackCloudId"),
        (SecurityConnectionKind::DockerHost, "dockerHostId"),
        (SecurityConnectionKind::PodmanHost, "podmanHostId"),
        (SecurityConnectionKind::NetworkDevice, "networkDeviceId"),
        (SecurityConnectionKind::CloudResource, "cloudResourceId"),
        (
            SecurityConnectionKind::ServerlessFunction,
            "serverlessFunctionId",
        ),
        (SecurityConnectionKind::Monitor, "monitorId"),
    ];
    for (kind, col) in expected_some {
        let spec = owner_table_spec(kind);
        assert_eq!(spec.map(|s| s.column), Some(col));
    }
    assert!(owner_table_spec(SecurityConnectionKind::InventoryItem).is_none());
    assert!(owner_table_spec(SecurityConnectionKind::User).is_none());

    // 2. pick_last_change: invalid timestamp skipped, latest before wins, earliest after wins when none before, empty -> None
    let first_det = Utc
        .with_ymd_and_hms(2026, 6, 1, 12, 0, 0)
        .single()
        .unwrap_or_else(Utc::now);
    let mk_change = |id: &str, ts: &str| ChangeWithVersion {
        base: crate::security_case_connections::connections::SecurityConnectionChangeJson {
            id: id.to_string(),
            time: ts.to_string(),
            title: format!("Deploy {id}"),
            event_type: "deployment".to_string(),
            cloud_change: None,
            cloud_health: None,
        },
        version: Some("v2".to_string()),
    };
    assert!(pick_last_change(&[mk_change("bad", "not-rfc3339")], Some(first_det)).is_none());
    let after_only = vec![
        mk_change("after-late", "2026-06-01T14:00:00Z"),
        mk_change("after-early", "2026-06-01T12:30:00Z"),
    ];
    let picked_after = pick_last_change(&after_only, Some(first_det));
    assert_eq!(
        picked_after
            .as_ref()
            .map(|c| (c.id.as_str(), c.is_before_first_detection)),
        Some(("after-early", false))
    );
    let mixed = vec![
        mk_change("before-old", "2026-06-01T10:00:00Z"),
        mk_change("before-new", "2026-06-01T11:45:00Z"),
        mk_change("after", "2026-06-01T12:15:00Z"),
    ];
    let picked_before = pick_last_change(&mixed, Some(first_det));
    assert_eq!(
        picked_before
            .as_ref()
            .map(|c| (c.id.as_str(), c.is_before_first_detection)),
        Some(("before-new", true))
    );
    assert!(pick_last_change(&mixed, None).is_some_and(|c| c.is_before_first_detection));

    // 3. to_impact_peers sorting (known first, then callCount desc, then name asc) + max cap
    let peer_rows = vec![
        json!("not-object"),
        json!({ "otherKey": "u-b", "otherKnown": false, "callCount": 500, "otherName": "Beta", "otherType": "service" }),
        json!({ "otherKey": "k-z", "otherKnown": true, "callCount": 10, "otherName": "Zeta", "otherType": "service" }),
        json!({ "otherKey": "k-a", "otherKnown": true, "callCount": 10, "otherName": "Alpha", "otherType": "service" }),
        json!({ "otherKey": "k-top", "otherKnown": true, "callCount": 99, "otherName": "", "otherType": "db" }),
    ];
    let peers = to_impact_peers(&peer_rows, 3);
    assert_eq!(peers.len(), 3);
    assert_eq!(peers[0].key, "k-top");
    assert_eq!(peers[0].name, "k-top");
    assert_eq!(peers[1].key, "k-a");
    assert_eq!(peers[2].key, "k-z");

    // 4. build_internet_exposure: sorting by outcome rank then time, dedup, private filtering, max cap, unknown when empty
    let t1 = first_det;
    let t2 = first_det + Duration::minutes(5);
    let exp = build_internet_exposure(
        &[
            ReachedRequest {
                address: "198.51.100.2".to_string(),
                time: t2,
                request_outcome: "Reached App".to_string(),
            },
            ReachedRequest {
                address: "198.51.100.1".to_string(),
                time: t1,
                request_outcome: "Reached Database".to_string(),
            },
            ReachedRequest {
                address: "198.51.100.1".to_string(), // duplicate IP skipped
                time: t2,
                request_outcome: "Reached App".to_string(),
            },
            ReachedRequest {
                address: "10.0.0.5".to_string(), // private skipped
                time: t1,
                request_outcome: "Reached Database".to_string(),
            },
        ],
        &[
            RecordAddress {
                record_name: "fw".to_string(),
                address: "not-an-ip".to_string(),
            },
            RecordAddress {
                record_name: "fw".to_string(),
                address: "198.51.100.1".to_string(), // already seen
            },
            RecordAddress {
                record_name: "fw".to_string(),
                address: "203.0.113.44".to_string(),
            },
        ],
        2,
    );
    assert_eq!(exp.exposure, SecurityCaseInternetExposure::Yes);
    assert_eq!(exp.evidence.len(), 2);
    assert_eq!(exp.evidence[0].address, "198.51.100.1");
    assert_eq!(exp.evidence[1].address, "198.51.100.2");

    let exp_unknown = build_internet_exposure(&[], &[], 5);
    assert_eq!(exp_unknown.exposure, SecurityCaseInternetExposure::Unknown);

    // 5. fold_edge_activity_rows: all edge actions (blocked, challenged, passed-challenge, logged, let-through, other)
    //    and all app request outcomes (Rejected, ReachedApp, Errored, ReachedDatabase, unknown)
    let edge_rows = vec![
        json!("skip"),
        json!({ "principalIp": "", "edgeAction": "blocked", "requests": "1" }),
        json!({ "principalIp": "203.0.113.8", "vendorName": "", "edgeAction": "blocked", "requests": "5" }),
        json!({ "principalIp": "203.0.113.8", "vendorName": "Edge", "edgeAction": "logged", "requests": "4" }),
        json!({ "principalIp": "203.0.113.8", "vendorName": "Edge", "edgeAction": "let-through", "requests": "3" }),
        json!({ "principalIp": "203.0.113.8", "vendorName": "Edge", "edgeAction": "custom-rule", "requests": "2" }),
        json!({ "principalIp": "203.0.113.8", "edgeAction": "", "requestOutcome": "Rejected", "requests": "6" }),
        json!({ "principalIp": "203.0.113.8", "edgeAction": "", "requestOutcome": "Reached App", "requests": "7" }),
        json!({ "principalIp": "203.0.113.8", "edgeAction": "", "requestOutcome": "Errored", "requests": "8" }),
        json!({ "principalIp": "203.0.113.8", "edgeAction": "", "requestOutcome": "Reached Database", "requests": "9" }),
        json!({ "principalIp": "203.0.113.8", "edgeAction": "", "requestOutcome": "Unknown", "requests": "1" }),
    ];
    let folded = fold_edge_activity_rows(&edge_rows, &["203.0.113.8".to_string()]);
    assert_eq!(folded.addresses.len(), 1);
    let e = &folded.addresses[0];
    assert_eq!(e.edges[0].edge, "Edge");
    assert_eq!(e.edges[0].blocked, 5);
    assert_eq!(e.edges[0].logged, 4);
    assert_eq!(e.edges[0].let_through, 3);
    assert_eq!(e.edges[0].other, 2);
    assert_eq!(e.app.rejected, 6);
    assert_eq!(e.app.reached_app, 7);
    assert_eq!(e.app.errored, 8);
    assert_eq!(e.app.reached_database, 9);
}

#[tokio::test]
async fn build_case_impact_covers_cloud_changes_status_pages_network_device_addresses_and_rbac(
) -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let (_ch_db, ch) = ou_testkit::or_skip!(
        fresh_clickhouse_tables(&["SecurityEventItemV1", TABLE_CHANGE_EVENT_V1]).await?
    );
    let store =
        PgPlatformStore::new(pool.clone(), &PlatformConfig::default()).with_clickhouse(ch.clone());
    let service = make_service(&pool);
    let root = InteractionProps::root();
    let now = Utc::now();

    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Impact Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("imp-{}", project_id.simple()))
    .execute(&pool)
    .await?;

    // Seed Host + Monitor + MonitorHost + StatusPage + StatusPageResource
    // + CloudResource (triggers cloud_ids ChangeEventV1 query in read_changes!)
    // + NetworkDevice (triggers read_record_addresses NetworkDevice branch!)
    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'imp-host-1', $3, 'imp-host-1.internal', '203.0.113.101', 1, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
    .execute(&pool)
    .await?;

    let nd_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "dnsName", "otherAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'imp-fw-1', $3, '203.0.113.102', 'imp-fw-1.internal', '203.0.113.103, 10.0.0.9', 1, NOW(), NOW())"#,
    )
    .bind(nd_id)
    .bind(project_id)
    .bind(format!("nd-{}", nd_id.simple()))
    .execute(&pool)
    .await?;

    let cr_id = Uuid::new_v4();
    let cr_arn = "arn:aws:ec2:us-east-1:999988887777:instance/i-imp01";
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'imp-ec2', $3, 'i-imp01', $4, 1, NOW(), NOW())"#,
    )
    .bind(cr_id)
    .bind(project_id)
    .bind(format!("cr-{}", cr_id.simple()))
    .bind(cr_arn)
    .execute(&pool)
    .await?;

    let mon_status_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "projectId", "name", "slug", "color", "isOperationalState", "priority", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Operational', $3, '#22c55e', TRUE, 1, 1, NOW(), NOW())"#,
    )
    .bind(mon_status_id)
    .bind(project_id)
    .bind(format!("ms-{}", mon_status_id.simple()))
    .execute(&pool)
    .await?;

    let mon_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Imp Host Monitor', $3, 'Ping', $4, 1, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("m-{}", mon_id.simple()))
    .bind(mon_status_id)
    .execute(&pool)
    .await?;
    sqlx::query(r#"INSERT INTO "MonitorHost" ("monitorId", "hostId") VALUES ($1, $2)"#)
        .bind(mon_id)
        .bind(host_id)
        .execute(&pool)
        .await?;

    let sp_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug", "isPublicStatusPage",
               "showIncidentsOnStatusPage", "enableEmailSubscribers",
               "allowSubscribersToChooseResources", "allowSubscribersToChooseEventTypes")
           VALUES ($1, 1, $2, 'Customer Status', $3, TRUE, TRUE, TRUE, FALSE, FALSE)"#,
    )
    .bind(sp_id)
    .bind(project_id)
    .bind(format!("sp-{}", sp_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageResource" ("_id", "version", "projectId", "statusPageId", "monitorId", "displayName", "order")
           VALUES ($1, 1, $2, $3, $4, 'Core API', 1)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(sp_id)
    .bind(mon_id)
    .execute(&pool)
    .await?;

    // Seed ChangeEventV1 for CloudResource (`attributes['oneuptime.resource.id'] = cr_id`)
    insert_ch_row(
        &ch,
        TABLE_CHANGE_EVENT_V1,
        &json!({
            "_id": Uuid::new_v4().to_string(),
            "projectId": project_id.to_string(),
            "time": format_clickhouse_datetime64(now - Duration::hours(2)),
            "timeUnixNano": (now - Duration::hours(2)).timestamp_nanos_opt().unwrap_or(0),
            "createdAt": format_clickhouse_datetime(now),
            "eventType": "config-change",
            "title": "Security group updated",
            "primaryEntityId": Uuid::new_v4().to_string(),
            "attributes": {
                "oneuptime.resource.id": cr_id.to_string(),
                "service.version": "2026.06"
            }
        }),
    )
    .await?;

    // Seed SecurityCase naming Host, NetworkDevice, CloudResource
    let status_id = Uuid::new_v4();
    let prio_id = Uuid::new_v4();
    let case_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "SecurityCaseStatus" ("_id", "version", "projectId", "name", "slug", "color", "isNewStatus", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'New', $3, '#ef4444', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(status_id)
    .bind(project_id)
    .bind(format!("st-{}", status_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCasePriority" ("_id", "version", "projectId", "name", "slug", "color", "isHighPriority", "order", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'High', $3, '#ea580c', TRUE, 1, NOW(), NOW())"#,
    )
    .bind(prio_id)
    .bind(project_id)
    .bind(format!("pr-{}", prio_id.simple()))
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityCase" ("_id", "version", "projectId", "title", "securityCaseStatusId", "securityCasePriorityId", "entities", "firstDetectedAt", "lastDetectedAt", "createdAt", "updatedAt")
           VALUES ($1, 1, $2, 'Impact Case', $3, $4, $5, $6, $7, NOW(), NOW())"#,
    )
    .bind(case_id)
    .bind(project_id)
    .bind(status_id)
    .bind(prio_id)
    .bind(json!([
        { "type": "Host", "value": "imp-host-1.internal" },
        { "type": "Host", "value": "imp-fw-1.internal" },
        { "type": "Other", "value": cr_arn }
    ]))
    .bind(now - Duration::minutes(30))
    .bind(now - Duration::minutes(1))
    .execute(&pool)
    .await?;

    let impact = build_case_impact(
        &pool,
        &service,
        Some(&ch),
        &store,
        project_id,
        case_id,
        &root,
        now,
    )
    .await?
    .ok_or("expected impact")?;
    let status_pages = impact
        .status_pages
        .as_deref()
        .ok_or("expected status pages")?;
    assert_eq!(status_pages.len(), 1);
    assert_eq!(status_pages[0].name, "Customer Status");
    assert_eq!(impact.internet.exposure, SecurityCaseInternetExposure::Yes);
    // NetworkDevice public addresses should be included in internet evidence!
    assert!(impact
        .internet
        .evidence
        .iter()
        .any(|e| e.address == "203.0.113.102" || e.address == "203.0.113.103"));
    // CloudResource should have its ChangeEventV1 last_change attached!
    assert!(impact
        .records
        .iter()
        .any(|r| r.id == cr_id.to_string() && r.last_change.is_some()));

    // Caller with only SecurityViewer permission (cannot read StatusPage/Monitor/etc.) still gets structured response
    let viewer = member_with_perms(project_id, vec![UserPermission::allow("SecurityViewer")]);
    let viewer_impact = build_case_impact(
        &pool, &service, None, &store, project_id, case_id, &viewer, now,
    )
    .await?
    .ok_or("expected viewer impact")?;
    assert!(
        !viewer_impact.unreadable_sources.is_empty() || !viewer_impact.failed_sources.is_empty()
    );

    Ok(())
}

/// What a record of a case calls, and what calls it, is told to those who read it in the
/// inventory.
#[tokio::test]
async fn the_neighbours_of_a_record_are_those_that_its_reader_reaches() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default());
    let service = make_service(&pool);
    let [project, payments, search_label, checkout, search, item] =
        std::array::from_fn(|_| Uuid::new_v4());
    sqlx::raw_sql(sqlx::AssertSqlSafe(format!(
        r#"INSERT INTO "Project" ("_id", version, name, slug) VALUES ('{project}', 1, 'Shop', 'shop');
           INSERT INTO "Label" ("_id", version, "projectId", name, slug, color)
           VALUES ('{payments}', 1, '{project}', 'Payments', 'payments', '#0000ff'),
                  ('{search_label}', 1, '{project}', 'Search', 'search', '#00ff00');
           INSERT INTO "Service" ("_id", version, "projectId", name, slug)
           VALUES ('{checkout}', 1, '{project}', 'checkout', 'checkout'),
                  ('{search}', 1, '{project}', 'search', 'search');
           INSERT INTO "ServiceLabel" ("serviceId", "labelId")
           VALUES ('{checkout}', '{payments}'), ('{search}', '{search_label}');
           INSERT INTO "InventoryItem" ("_id", version, "projectId", "entityKey", "entityType", "displayName", "resourceId", "lastSeenAt")
           VALUES ('{item}', 1, '{project}', 'svc:checkout', 'service', 'Checkout', '{checkout}', now()),
                  (gen_random_uuid(), 1, '{project}', 'svc:search', 'service', 'Search', '{search}', now()),
                  (gen_random_uuid(), 1, '{project}', 'svc:ledger', 'service', 'Ledger', NULL, now());
           INSERT INTO "InventoryItemRelationship" (version, "projectId", "fromEntityKey", "toEntityKey", "relationshipType", "lastSeenAt")
           VALUES (1, '{project}', 'svc:checkout', 'svc:search', 'depends-on', now()),
                  (1, '{project}', 'svc:ledger', 'svc:checkout', 'depends-on', now());"#
    )))
    .execute(&pool)
    .await?;
    let resources = [SecurityConnectedResourceJson {
        kind: SecurityConnectionKind::Service,
        id: checkout.to_string(),
        name: "checkout".to_string(),
        certainty: SecurityConnectionCertainty::Exact,
        status: None,
        matches: Vec::new(),
        active_incidents: None,
        active_alerts: None,
        monitors: None,
        recent_changes: None,
        inventory_item_id: Some(item.to_string()),
        on_call_schedules: None,
        teams: None,
    }];
    let read = || UserPermission::allow("ReadTelemetryService");
    let blocked = UserPermission::block("ReadTelemetryService");
    for (permissions, called) in [
        (vec![read()], &["Search"][..]),
        (vec![read().with_labels([payments.to_string()])], &[]),
        (
            vec![read(), blocked.with_labels([search_label.to_string()])],
            &[],
        ),
    ] {
        let props = member_with_perms(project, permissions);
        let now = Utc::now();
        let facts = read_dependencies(&service, &store, project, &resources, &props, now).await?;
        let key = record_key(SecurityConnectionKind::Service, &resources[0].id);
        let facts = facts.get(&key).ok_or("nothing is told of the service")?;
        let names = |peers: &[SecurityCaseImpactPeerJson]| -> Vec<String> {
            peers.iter().map(|peer| peer.name.clone()).collect()
        };
        assert_eq!(names(&facts.calls), called);
        assert_eq!(names(&facts.called_by), ["Ledger"]);
    }
    Ok(())
}
