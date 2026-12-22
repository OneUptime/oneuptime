use super::*;
use ou_db_pg::testing::fresh_pool;
use ou_db_pg::{
    DbError, InteractionProps, PgService, PgServiceConfig, SqlxPgExecutor, UserPermission,
    UserTenantAccessPermission,
};
use serde_json::json;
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

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, 'Records Test', $2, 1, NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("rec-{}", project_id.simple()))
    .execute(pool)
    .await?;
    Ok(project_id)
}

#[test]
fn collector_tracks_unreadable_failed_deduplication_and_error_classification() {
    let mut collector = Collector::default();
    collector.mark_unreadable(SecurityConnectionKind::Host);
    collector.mark_unreadable(SecurityConnectionKind::Host);
    collector.mark_failed(SecurityConnectionKind::CloudResource);
    collector.mark_failed(SecurityConnectionKind::CloudResource);
    collector.record_error(
        SecurityConnectionKind::NetworkDevice,
        &DbError::NotAuthorized("denied".to_string()),
    );
    collector.record_error(
        SecurityConnectionKind::OpenStackCloud,
        &DbError::PaymentRequired("upgrade".to_string()),
    );
    collector.record_error(
        SecurityConnectionKind::Monitor,
        &DbError::Database("connection reset".to_string()),
    );

    assert_eq!(
        collector.unreadable_order,
        vec![
            SecurityConnectionKind::Host,
            SecurityConnectionKind::NetworkDevice,
            SecurityConnectionKind::OpenStackCloud,
        ]
    );
    assert_eq!(
        collector.failed_order,
        vec![
            SecurityConnectionKind::CloudResource,
            SecurityConnectionKind::Monitor,
        ]
    );

    // escape_like_literal escapes \, %, _
    assert_eq!(escape_like_literal(r"a%b_c\d"), r"a\%b\_c\\d");
    assert_eq!(escape_like_literal("plain-host"), "plain-host");
}

#[tokio::test]
async fn match_names_addresses_cloud_endpoints_and_rbac_cover_all_record_paths() -> TestResult {
    let (_pg, pool) = ou_testkit::or_skip!(fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let service = make_service(&pool);
    let root = InteractionProps::root();

    // Seed OpenStackCloud, KubernetesCluster (with empty name -> fallback to clusterIdentifier),
    // NetworkDevice (with empty name -> fallback to hostname, plus dnsName & otherAddresses),
    // CloudResource (with cloudEndpoints host + public IP, and a second CloudResource sharing another IP),
    // Host (with empty name -> fallback to hostIdentifier, plus hostIpAddresses),
    // Monitor (with empty name -> fallback to target, plus Operational status),
    // and Label for label-scoped RBAC check.
    let os_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "OpenStackCloud" ("_id", "projectId", "name", "slug", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'openstack-prod-eu.internal', $3, 1, NOW(), NOW())"#,
    )
    .bind(os_id)
    .bind(project_id)
    .bind(format!("os-{}", os_id.simple()))
    .execute(&pool)
    .await?;

    let k8s_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "projectId", "name", "slug", "clusterIdentifier", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '', $3, 'k8s-eu-west-1.internal', 1, NOW(), NOW())"#,
    )
    .bind(k8s_id)
    .bind(project_id)
    .bind(format!("k8s-{}", k8s_id.simple()))
    .execute(&pool)
    .await?;

    let nd_id = Uuid::new_v4();
    let nd_noname_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "NetworkDevice" ("_id", "projectId", "name", "slug", "hostname", "dnsName", "otherAddresses", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $3, 'edge-router-1', $4, '198.51.100.88', 'router1.acme.internal', '198.51.100.89', 1, NOW(), NOW()),
           ($2, $3, '', $5, 'switch-core.acme.internal', 'switch-core.acme.internal', '198.51.100.90', 1, NOW(), NOW())"#,
    )
    .bind(nd_id)
    .bind(nd_noname_id)
    .bind(project_id)
    .bind(format!("nd1-{}", nd_id.simple()))
    .bind(format!("nd2-{}", nd_noname_id.simple()))
    .execute(&pool)
    .await?;

    let cr_id = Uuid::new_v4();
    let cr_shared_a = Uuid::new_v4();
    let cr_shared_b = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" ("_id", "projectId", "name", "slug", "resourceIdentifier", "providerResourceId", "cloudEndpoints", "version", "createdAt", "updatedAt")
           VALUES
           ($1, $4, 'edge-alb', $5, 'alb-res-1', 'arn:aws:elb:us-east-1:111122223333:loadbalancer/app/edge/1', $8, 1, NOW(), NOW()),
           ($2, $4, 'shared-nat-a', $6, 'nat-a', 'arn:aws:ec2:us-east-1:111122223333:natgateway/nat-a', $9, 1, NOW(), NOW()),
           ($3, $4, 'shared-nat-b', $7, 'nat-b', 'arn:aws:ec2:us-east-1:111122223333:natgateway/nat-b', $9, 1, NOW(), NOW())"#,
    )
    .bind(cr_id)
    .bind(cr_shared_a)
    .bind(cr_shared_b)
    .bind(project_id)
    .bind(format!("cr1-{}", cr_id.simple()))
    .bind(format!("cr2-{}", cr_shared_a.simple()))
    .bind(format!("cr3-{}", cr_shared_b.simple()))
    .bind(json!(["alb-edge.acme.internal", "203.0.113.55"]))
    .bind(json!(["203.0.113.77"]))
    .execute(&pool)
    .await?;

    let host_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "projectId", "name", "slug", "hostIdentifier", "hostIpAddresses", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '', $3, 'app-node-1.acme.internal', '10.20.30.40, 203.0.113.66', 1, NOW(), NOW())"#,
    )
    .bind(host_id)
    .bind(project_id)
    .bind(format!("h-{}", host_id.simple()))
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
        r#"INSERT INTO "Monitor" ("_id", "projectId", "name", "slug", "monitorType", "currentMonitorStatusId", "monitorSteps", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, '', $3, 'Website', $4, $5, 1, NOW(), NOW())"#,
    )
    .bind(mon_id)
    .bind(project_id)
    .bind(format!("m-{}", mon_id.simple()))
    .bind(mon_status_id)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": {
            "monitorStepsInstanceArray": [
                {
                    "_type": "MonitorStep",
                    "value": {
                        "monitorDestination": { "_type": "URL", "value": "https://portal.acme.internal/status" }
                    }
                }
            ]
        }
    }))
    .execute(&pool)
    .await?;

    // 1. candidate_ids_by_text_columns with both exact values and prefixes across multiple columns
    let cand = candidate_ids_by_text_columns(
        &pool,
        "NetworkDevice",
        &["name", "hostname", "dnsName"],
        project_id,
        &["switch-core.acme.internal".to_string()],
        &["router1".to_string(), "switch-core".to_string()],
        50,
    )
    .await?;
    assert!(cand.contains(&nd_id));
    assert!(cand.contains(&nd_noname_id));

    // 2. Full resolve_connected_records exercising OpenStackCloud name, K8s clusterIdentifier,
    //    NetworkDevice name/hostname/dnsName/otherAddresses, CloudResource endpoint host & sole/shared public IP,
    //    Host sole public IP & private IP, and Monitor URL match.
    let entities = vec![
        SecurityEntity::new(ENTITY_HOST, "openstack-prod-eu.internal"),
        SecurityEntity::new(ENTITY_HOST, "k8s-eu-west-1.internal"),
        SecurityEntity::new(ENTITY_HOST, "router1.acme.internal"),
        SecurityEntity::new(ENTITY_HOST, "switch-core"),
        SecurityEntity::new(ENTITY_HOST, "alb-edge.acme.internal"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.55"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.77"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "198.51.100.89"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.66"),
        SecurityEntity::new(ENTITY_IP_ADDRESS, "10.20.30.40"),
        SecurityEntity::new(ENTITY_URL, "https://portal.acme.internal/status"),
        SecurityEntity::new(
            ENTITY_OTHER,
            "arn:aws:elb:us-east-1:111122223333:loadbalancer/app/edge/1",
        ),
    ];
    let resolved =
        resolve_connected_records(&pool, &service, project_id, &entities, &[], &[], &root).await;
    assert!(resolved.failed_kinds.is_empty());
    assert!(resolved.unreadable_kinds.is_empty());
    let has_kind_id = |k: SecurityConnectionKind, id: Uuid| {
        resolved
            .records
            .iter()
            .any(|r| r.kind == k && r.id == id.to_string())
    };
    assert!(has_kind_id(SecurityConnectionKind::OpenStackCloud, os_id));
    assert!(has_kind_id(
        SecurityConnectionKind::KubernetesCluster,
        k8s_id
    ));
    assert!(has_kind_id(SecurityConnectionKind::NetworkDevice, nd_id));
    assert!(has_kind_id(
        SecurityConnectionKind::NetworkDevice,
        nd_noname_id
    ));
    assert!(has_kind_id(SecurityConnectionKind::CloudResource, cr_id));
    assert!(has_kind_id(
        SecurityConnectionKind::CloudResource,
        cr_shared_a
    ));
    assert!(has_kind_id(
        SecurityConnectionKind::CloudResource,
        cr_shared_b
    ));
    assert!(has_kind_id(SecurityConnectionKind::Host, host_id));
    assert!(has_kind_id(SecurityConnectionKind::Monitor, mon_id));

    // Also verify resolve_linkable_records (only_linkable = true path in match_network_device_names)
    let linkable =
        resolve_linkable_records(&pool, &service, project_id, &entities, &[], &[], &root).await;
    assert!(!linkable.records.is_empty());

    // 3. Restricted caller with NO permissions marks tables unreadable (exercises record_error -> mark_unreadable across tables)
    let nobody = member_with_perms(project_id, Vec::new());
    let restricted =
        resolve_connected_records(&pool, &service, project_id, &entities, &[], &[], &nobody).await;
    assert!(!restricted.unreadable_kinds.is_empty());

    // 4. Label-scoped caller: label only Prod host, verify non-labeled host is hidden by read_visible_ids
    let prod_label = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Label" ("_id", "projectId", "name", "slug", "color", "version", "createdAt", "updatedAt")
           VALUES ($1, $2, 'Prod', $3, '#ff0000', 1, NOW(), NOW())"#,
    )
    .bind(prod_label)
    .bind(project_id)
    .bind(format!("lbl-{}", prod_label.simple()))
    .execute(&pool)
    .await?;
    let mut scoped_perm = UserPermission::allow("ProjectMember");
    scoped_perm.label_ids = vec![prod_label.to_string()];
    let scoped = member_with_perms(project_id, vec![scoped_perm]);
    let scoped_res = resolve_connected_records(
        &pool,
        &service,
        project_id,
        &[SecurityEntity::new(ENTITY_IP_ADDRESS, "203.0.113.66")],
        &[],
        &[],
        &scoped,
    )
    .await;
    // Host has no Prod label -> hidden from scoped caller even though root saw address holder
    assert!(!scoped_res
        .records
        .iter()
        .any(|r| r.kind == SecurityConnectionKind::Host && r.id == host_id.to_string()));

    // 5. Closed pool exercises DB error -> mark_failed across matchers
    let (_pg2, dead_pool) = ou_testkit::or_skip!(fresh_pool().await?);
    dead_pool.close().await;
    let dead_service = make_service(&dead_pool);
    let failed = resolve_connected_records(
        &dead_pool,
        &dead_service,
        project_id,
        &entities,
        &[],
        &[],
        &root,
    )
    .await;
    assert!(!failed.failed_kinds.is_empty());

    Ok(())
}
