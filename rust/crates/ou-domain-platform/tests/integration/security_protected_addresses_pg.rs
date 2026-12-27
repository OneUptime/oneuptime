//! Everything a project protects, which no block may touch (Node's `SecurityProtectedAddresses`
//! and `SecurityBlocklistFeedProtection`): on the test PostgreSQL, through the `SecurityBlock`
//! hooks and the blocklist feed's store. The project's own list, its hosts, probes, Address Names
//! and Trusted Proxies, the ranges not on the internet, OneUptime Cloud's probes and Google
//! Cloud's front ends each protect an address; a source that cannot be read refuses the block,
//! and the feed serves nothing new, rather than risk cutting the project's own site off.

use ou_cache::LocalCacheBackend;
use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_data::{render_blocklist_feed_for_family, BlocklistFeedFormat};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_protected_addresses::{
    ProtectedAddressSource, ProtectedAddresses,
};
use ou_domain_platform::state::{
    BlocklistFeedEntry, PlatformConfig, PlatformStore, SecurityBlocklistFeedRecord,
};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_telemetry_jobs::liveness_sweeps::cleanup_stale_cloud_resources;
use ou_workers::{execution::JobDeadline, ExecutorDeps};
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "21111111-1111-4111-8111-111111111111";
const ADA: &str = "24444444-4444-4444-8444-444444444444";
/// OneUptime Cloud's probes, as `IP_WHITELIST` lists them.
const IP_WHITELIST: &str = "198.51.100.250, 198.51.100.240/29";

/// A project whose host web-3 holds 203.0.113.7, whose probe checks from 198.51.100.77, which
/// named 192.0.2.0/25 "Office" and trusts 198.51.100.200 as its proxy, and which listed
/// 198.51.100.128/26 as protected.
async fn project(pool: &PgPool) -> TestResult {
    let project = Uuid::parse_str(PROJECT)?;
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "version", "name", "slug", "securityTrustedProxies")
           VALUES ($1, 1, 'Acme', 'acme', '198.51.100.200')"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, 'ada@example.com', 'ada')"#)
        .bind(ADA)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "Host" ("_id", "version", "projectId", "name", "slug", "hostIdentifier",
               "hostIpAddresses")
           VALUES ($1, 1, $2, 'web-3', 'web-3', 'host-web-3', '203.0.113.7, 10.0.0.5')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "version", "projectId", "key", "name", "slug",
               "probeVersion", "egressIpAddress")
           VALUES ($1, 1, $2, 'probe-key', 'Edge probe', 'edge-probe', '1.0.0', '198.51.100.77')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "NetworkAddressName" ("_id", "version", "projectId", "name", "address")
           VALUES ($1, 1, $2, 'Office', '192.0.2.0/25')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType",
               "value", "description")
           VALUES ($1, 1, $2, 'IP Address', '198.51.100.128/26', 'Payment partners')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .execute(pool)
    .await?;
    Ok(())
}

fn service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None).with_protected_addresses(Arc::new(
            ProtectedAddresses::new(pool.clone(), IP_WHITELIST, SsrfPolicy::default()),
        )),
    )?;
    Ok(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig {
            hooks,
            ..PgServiceConfig::default()
        },
    ))
}

/// Ada, a Security Member of the project, who may block but may not read its hosts.
fn ada() -> InteractionProps {
    let mut props = InteractionProps::for_user(ADA, Some(PROJECT));
    props.current_plan = Some(PlanType::Enterprise);
    props.user_global_access_permission = Some(UserGlobalAccessPermission {
        project_ids: vec![PROJECT.to_string()],
        global_permissions: Vec::new(),
    });
    props.user_tenant_access_permission.insert(
        PROJECT.to_string(),
        UserTenantAccessPermission {
            permissions: vec![UserPermission::allow("SecurityMember")],
            is_sso_sign_in_awaited: false,
        },
    );
    props
}

/// Ada, who may read the hosts that carry `label` as well.
fn ada_reading_hosts_of(label: Uuid) -> InteractionProps {
    let mut props = ada();
    if let Some(access) = props.user_tenant_access_permission.get_mut(PROJECT) {
        access.permissions.push(UserPermission {
            label_ids: vec![label.to_string()],
            ..UserPermission::allow("ReadHost")
        });
    }
    props
}

/// OneUptime itself, writing in the project: a playbook, a policy.
fn oneuptime() -> InteractionProps {
    InteractionProps {
        tenant_id: Some(PROJECT.to_string()),
        ..InteractionProps::root()
    }
}

/// What blocking `value` as `props` is answered with: the block's value, or the refusal.
async fn block(service: &PgService, value: &str, props: &InteractionProps) -> String {
    let table = match ou_db_pg::metadata::find_table("SecurityBlock") {
        Some(table) => table,
        None => return "no SecurityBlock table".to_string(),
    };
    let mut data: Map<String, Value> = Map::new();
    data.insert("projectId".to_string(), json!(PROJECT));
    data.insert("value".to_string(), json!(value));
    match service.create(table, data, props, Vec::new()).await {
        Ok(created) => format!(
            "blocked {}",
            created
                .record
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default()
        ),
        Err(DbError::BadData(message)) => message,
        Err(other) => format!("failed: {other}"),
    }
}

#[tokio::test]
async fn a_block_of_an_address_the_project_holds_is_refused_saying_what_holds_it() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let service = service(&pool)?;

    for (value, as_oneuptime, as_ada) in [
        (
            "203.0.113.0/24",
            "203.0.113.0/24 holds 203.0.113.7. 203.0.113.7 is the address of host web-3.",
            // Ada may not read the project's hosts: she is told only that it is its own.
            "203.0.113.0/24 holds 203.0.113.7. 203.0.113.7 is one of your project's own addresses.",
        ),
        (
            "198.51.100.77",
            "198.51.100.77 is the address your probe Edge probe checks from.",
            "198.51.100.77 is one of your project's own addresses.",
        ),
        (
            "198.51.100.130",
            "198.51.100.130 is inside 198.51.100.128/26. 198.51.100.128/26 is on your Protected Entities list.",
            "198.51.100.130 is inside 198.51.100.128/26. 198.51.100.128/26 is on your Protected Entities list.",
        ),
        (
            "192.0.2.10",
            "192.0.2.10 is inside 192.0.2.0/25. 192.0.2.0/25 is named Office in your Address Names.",
            "192.0.2.10 is inside 192.0.2.0/25. 192.0.2.0/25 is one of your project's own addresses.",
        ),
        (
            "198.51.100.200",
            "198.51.100.200 is on your Trusted Proxies: OneUptime trusts it as one of your own proxies, and blocking it would cut off everyone it forwards.",
            "198.51.100.200 is on your Trusted Proxies: OneUptime trusts it as one of your own proxies, and blocking it would cut off everyone it forwards.",
        ),
        (
            "198.51.100.243",
            "198.51.100.243 is inside 198.51.100.240/29. 198.51.100.240/29 is one of OneUptime Cloud's probe addresses.",
            "198.51.100.243 is inside 198.51.100.240/29. 198.51.100.240/29 is one of OneUptime Cloud's probe addresses.",
        ),
        (
            "35.191.20.4",
            "35.191.20.4 is inside 35.191.0.0/16. 35.191.0.0/16 is where Google Cloud's front ends and health checks connect from, and nobody else does: blocking it would cut off the visitors of a Google Cloud load balancer in front of your app and fail its health checks.",
            "35.191.20.4 is inside 35.191.0.0/16. 35.191.0.0/16 is where Google Cloud's front ends and health checks connect from, and nobody else does: blocking it would cut off the visitors of a Google Cloud load balancer in front of your app and fail its health checks.",
        ),
    ] {
        assert_eq!(block(&service, value, &oneuptime()).await, as_oneuptime, "{value}");
        assert_eq!(block(&service, value, &ada()).await, as_ada, "{value}");
    }

    // An address nothing protects is blocked.
    assert_eq!(
        block(&service, "203.0.113.200", &ada()).await,
        "blocked 203.0.113.200"
    );

    // While a source of what the project protects cannot be read, no block of an address is made:
    // the one it would protect may be among what could not be read.
    sqlx::query(r#"ALTER TABLE "NetworkEndpoint" RENAME TO "NetworkEndpointMoved""#)
        .execute(&pool)
        .await?;
    assert_eq!(
        block(&service, "203.0.113.201", &ada()).await,
        "OneUptime could not check whether 203.0.113.201 is one of your own addresses, so it did not block it. Try again in a minute."
    );
    // What is protected is still refused as protected: a source that answered says so.
    assert_eq!(
        block(&service, "203.0.113.7", &oneuptime()).await,
        "203.0.113.7 is the address of host web-3."
    );
    let stored: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityBlock""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(stored, 1);
    Ok(())
}

#[tokio::test]
async fn a_host_that_holds_an_address_is_named_to_who_may_read_that_host() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let service = service(&pool)?;
    let (shop, payments) = (Uuid::new_v4(), Uuid::new_v4());
    for (label, name) in [(shop, "Shop"), (payments, "Payments")] {
        sqlx::query(
            r#"INSERT INTO "Label" ("_id", "version", "projectId", "name", "slug", "color")
               VALUES ($1, 1, $2::uuid, $3, $3, '#000000')"#,
        )
        .bind(label)
        .bind(PROJECT)
        .bind(name)
        .execute(&pool)
        .await?;
    }
    sqlx::query(
        r#"INSERT INTO "HostLabel" ("hostId", "labelId")
           SELECT "_id", $1 FROM "Host" WHERE "name" = 'web-3'"#,
    )
    .bind(shop)
    .execute(&pool)
    .await?;

    // web-3 carries Shop: her permission for its hosts names it, one for others does not.
    assert_eq!(
        block(&service, "203.0.113.7", &ada_reading_hosts_of(shop)).await,
        "203.0.113.7 is the address of host web-3."
    );
    assert_eq!(
        block(&service, "203.0.113.7", &ada_reading_hosts_of(payments)).await,
        "203.0.113.7 is one of your project's own addresses."
    );
    Ok(())
}

/// A feed of the project serving `entries`.
fn feed(entries: &[&str]) -> SecurityBlocklistFeedRecord {
    SecurityBlocklistFeedRecord {
        id: Uuid::new_v4().to_string(),
        project_id: PROJECT.to_string(),
        name: "Palo Alto edge firewall".to_string(),
        secret_hash: Some("hash".to_string()),
        previous_secret_hash: None,
        previous_secret_expires_at: None,
        source_ip_allowlist: Vec::new(),
        entries: entries
            .iter()
            .map(|address| BlocklistFeedEntry {
                address: (*address).to_string(),
                is_ipv6: address.contains(':'),
                comment: None,
                active: true,
            })
            .collect(),
        protected_addresses: HashSet::new(),
        protection_check_unavailable: false,
        fetch_count: 0,
        last_fetched_at: None,
    }
}

#[tokio::test]
async fn the_addresses_of_a_cloud_account_that_cannot_be_read_stay_protected() -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    // A gateway of an account whose connection last read and listed it eight days ago.
    let gateway = format!(
        r#"INSERT INTO "CloudConnection" ("version", "projectId", "name", "provider", "secrets",
               "pullState")
           VALUES (1, '{PROJECT}', 'Main', 'aws', '{{}}', jsonb_build_object('accountReads',
               jsonb_build_object('111122223333', jsonb_build_object(
                   'readSince', now() - interval '60 days', 'readAt', now() - interval '8 days',
                   'listedAt', now() - interval '8 days'))));
           INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudResourceType",
               "cloudEndpoints", "cloudConnectionId", "lastSeenAt", "inventoriedAt")
           SELECT 1, "projectId", 'egress', 'egress', 'egress', 'resource', 'aws', '111122223333',
               'AWS::EC2::NatGateway', '["203.0.113.200"]', "_id", now() - interval '8 days',
               now() - interval '8 days'
           FROM "CloudConnection""#
    );
    sqlx::raw_sql(sqlx::AssertSqlSafe(gateway))
        .execute(&pool)
        .await?;
    let service = Arc::new(service(&pool)?);
    let cache = Arc::new(LocalCacheBackend::new(100));
    let deps = ExecutorDeps::new(pool.clone(), Arc::clone(&service), cache);
    cleanup_stale_cloud_resources(&deps, &JobDeadline::none()).await?;
    let answer = block(&service, "203.0.113.200", &oneuptime()).await;
    assert!(
        answer.starts_with("203.0.113.200 is the address of") && answer.contains("egress"),
        "{answer}"
    );
    Ok(())
}

#[tokio::test]
async fn a_blocklist_feed_serves_no_address_the_project_protects_and_nothing_new_when_it_cannot_tell(
) -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let store = PgPlatformStore::new(pool.clone(), &PlatformConfig::default())
        .with_protected_addresses(Arc::new(ProtectedAddresses::new(
            pool.clone(),
            IP_WHITELIST,
            SsrfPolicy::default(),
        )));
    let project = Uuid::parse_str(PROJECT)?;
    // Blocks made before what they touch was the project's own: a host that came up on one, an
    // address protected since. The feed holds each to what is protected as it serves it.
    for value in [
        "203.0.113.0/24",
        "198.51.100.9",
        "10.20.30.40",
        "198.51.100.77",
        "192.0.2.100",
        "35.191.20.4",
        "198.51.100.244",
        "2001:db8::/32",
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityBlock" ("_id", "version", "projectId", "indicatorType",
                   "value", "action", "state")
               VALUES ($1, 1, $2, $3, $4, 'Block', 'Active')"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(if value.contains('/') {
            "IpRange"
        } else {
            "IpAddress"
        })
        .bind(value)
        .execute(&pool)
        .await?;
    }
    let record = feed(&[]);
    store.upsert_blocklist_feed(record.clone()).await?;
    let loaded = store
        .get_blocklist_feed(&record.id)
        .await?
        .ok_or("the feed is kept")?;
    let loaded = store.hold_blocklist_feed_to_protections(loaded).await?;
    assert!(!loaded.protection_check_unavailable);
    let served = render_blocklist_feed_for_family(
        &loaded.entries,
        &loaded.protected_addresses,
        BlocklistFeedFormat::Plain,
        false,
        None,
    );
    let mut served: Vec<&str> = served
        .lines()
        .filter(|line| !line.starts_with('#'))
        .collect();
    served.sort_unstable();
    assert_eq!(served, ["198.51.100.9", "2001:db8::/32"], "{served:?}");

    // What protects an address cannot be read: the feed says so, and the firewall keeps the list
    // it has. This server keeps what it read a minute; another one, which has not read the
    // project yet, cannot tell.
    sqlx::query(r#"ALTER TABLE "NetworkAddressName" RENAME TO "NetworkAddressNameMoved""#)
        .execute(&pool)
        .await?;
    let cached = store
        .hold_blocklist_feed_to_protections(loaded.clone())
        .await?;
    assert!(!cached.protection_check_unavailable);
    let other_server = PgPlatformStore::new(pool.clone(), &PlatformConfig::default())
        .with_protected_addresses(Arc::new(ProtectedAddresses::new(
            pool.clone(),
            IP_WHITELIST,
            SsrfPolicy::default(),
        )));
    let unreadable = other_server
        .hold_blocklist_feed_to_protections(loaded.clone())
        .await?;
    assert!(unreadable.protection_check_unavailable);
    // A feed with nothing to serve has nothing to hold back.
    for (state, is_unavailable) in [("Lifted", false), ("Active", true)] {
        sqlx::query(r#"UPDATE "SecurityBlock" SET "state" = $1"#)
            .bind(state)
            .execute(&pool)
            .await?;
        let held = other_server
            .hold_blocklist_feed_to_protections(loaded.clone())
            .await?;
        assert_eq!(held.protection_check_unavailable, is_unavailable, "{state}");
    }
    // It reads again on the next fetch, not a minute later.
    sqlx::query(r#"ALTER TABLE "NetworkAddressNameMoved" RENAME TO "NetworkAddressName""#)
        .execute(&pool)
        .await?;
    let readable_again = other_server
        .hold_blocklist_feed_to_protections(loaded)
        .await?;
    assert!(!readable_again.protection_check_unavailable);
    Ok(())
}

/// Kubernetes node addresses (`kubernetes_node_protections`), Google Cloud load balancer
/// forwarding-rule naming (`google_load_balancer_name`, skipping Private Service Connect rules
/// with no `loadBalancingScheme`), and AWS load balancer DNS resolution (`resolve_load_balancer`).
#[tokio::test]
async fn kubernetes_nodes_gcp_forwarding_rules_and_aws_load_balancers_protect_addresses(
) -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let project_id = Uuid::parse_str(PROJECT)?;

    // 1. Kubernetes node with ExternalIP 203.0.113.55.
    let cluster_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "KubernetesCluster" ("_id", "version", "projectId", "name", "slug", "clusterIdentifier")
           VALUES ($1, 1, $2, 'prod-cluster', 'prod-cluster', 'prod-cluster')"#,
    )
    .bind(cluster_id)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "KubernetesResource" (
               "_id", "version", "projectId", "kubernetesClusterId", "kind", "name",
               "namespaceKey", "lastSeenAt", "status"
           ) VALUES (
               $1, 1, $2, $3, 'Node', 'worker-node-7', '', NOW(),
               '{"addresses":[{"type":"InternalIP","address":"10.99.0.5"},{"type":"ExternalIP","address":"203.0.113.55"}]}'::jsonb
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(cluster_id)
    .execute(&pool)
    .await?;

    // 2. GCP CloudConnection + two ForwardingRules: one PSC (no scheme, skipped) and one LB.
    let gcp_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
           VALUES ($1, 1, $2, 'GCP Prod', 'gcp', '{}'::jsonb)"#,
    )
    .bind(gcp_conn)
    .bind(project_id)
    .execute(&pool)
    .await?;
    for (name, slug, props) in [
        ("psc-endpoint", "psc-endpoint", json!({})),
        (
            "public-https-lb",
            "public-https-lb",
            json!({ "loadBalancingScheme": "EXTERNAL_MANAGED" }),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudResource" (
                   "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
                   "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudResourceType",
                   "cloudProperties", "cloudConnectionId", "lastSeenAt", "inventoriedAt"
               ) VALUES (
                   $1, 1, $2, $3, $4, $4, 'resource', 'gcp', 'gcp-proj-1',
                   'compute.googleapis.com/ForwardingRule', $5, $6, NOW(), NOW()
               )"#,
        )
        .bind(Uuid::new_v4())
        .bind(project_id)
        .bind(name)
        .bind(slug)
        .bind(props)
        .bind(gcp_conn)
        .execute(&pool)
        .await?;
    }

    // 3. AWS LoadBalancer with RFC 2606 `.invalid` hostname (exercises `resolve_load_balancer`
    //    and NXDOMAIN handling cleanly without blocking unrelated addresses).
    let aws_conn = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets")
           VALUES ($1, 1, $2, 'AWS Edge', 'aws', '{}'::jsonb)"#,
    )
    .bind(aws_conn)
    .bind(project_id)
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier",
               "cloudResourceKind", "cloudProvider", "cloudAccountId", "cloudResourceType",
               "cloudEndpoints", "cloudConnectionId", "lastSeenAt", "inventoriedAt"
           ) VALUES (
               $1, 1, $2, 'edge-alb', 'edge-alb', 'arn:aws:elb:edge-alb', 'resource', 'aws',
               '111122223333', 'AWS::ElasticLoadBalancingV2::LoadBalancer',
               '["nonexistent-edge-alb.invalid"]'::jsonb, $3, NOW(), NOW()
           )"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .bind(aws_conn)
    .execute(&pool)
    .await?;

    let svc = service(&pool)?;
    let node_refusal = block(&svc, "203.0.113.55", &oneuptime()).await;
    assert!(
        node_refusal.contains("worker-node-7"),
        "expected Kubernetes node name in refusal: {node_refusal}"
    );
    let node_ada = block(&svc, "203.0.113.55", &ada()).await;
    assert!(
        node_ada.contains("one of your project's own addresses"),
        "expected redacted refusal for Ada: {node_ada}"
    );

    // Google front-end group in `list_automatic_protections` names the real LB (`public-https-lb`
    // in `GCP Prod`) for a reader who may read cloud resources, skipping `psc-endpoint`, and stays
    // unnamed for Ada (who cannot read cloud resources).
    let protected = ProtectedAddresses::new(pool.clone(), IP_WHITELIST, SsrfPolicy::default());
    let listed_root = protected
        .list_automatic_protections(project_id, &svc, &oneuptime())
        .await;
    let gcp_group = listed_root
        .iter()
        .find(|group| group.source == ProtectedAddressSource::GoogleFrontEnd)
        .ok_or("missing GoogleFrontEnd group")?;
    assert!(
        gcp_group
            .protections
            .iter()
            .any(|p| { p.name == "public-https-lb" && p.location.as_deref() == Some("GCP Prod") }),
        "expected named GCP load balancer: {:?}",
        gcp_group.protections
    );
    assert!(gcp_group
        .protections
        .iter()
        .all(|p| p.name != "psc-endpoint"));
    let k8s_group = listed_root
        .iter()
        .find(|group| group.source == ProtectedAddressSource::KubernetesNode)
        .ok_or("missing KubernetesNode group")?;
    assert!(
        k8s_group
            .protections
            .iter()
            .any(|p| p.name == "worker-node-7" && p.protected_value == "203.0.113.55"),
        "expected Kubernetes node protection: {:?}",
        k8s_group.protections
    );

    let listed_ada = protected
        .list_automatic_protections(project_id, &svc, &ada())
        .await;
    let gcp_group_ada = listed_ada
        .iter()
        .find(|group| group.source == ProtectedAddressSource::GoogleFrontEnd)
        .ok_or("missing GoogleFrontEnd group for Ada")?;
    assert!(
        gcp_group_ada.protections.iter().all(|p| p.name.is_empty()),
        "expected unnamed GoogleFrontEnd protections for Ada: {:?}",
        gcp_group_ada.protections
    );

    // Unrelated public address is still blockable (confirming AWS LB NXDOMAIN resolved cleanly).
    assert_eq!(
        block(&svc, "203.0.113.209", &oneuptime()).await,
        "blocked 203.0.113.209"
    );
    Ok(())
}
