//! End-to-end PostgreSQL tests for `POST /api/security-trusted-proxies/automatic`
//! and `security_trusted_proxies::read_sources` (own load balancers, Google front ends,
//! pass-on load balancers, connected Cloudflare edge detection, RBAC, and refusals).
use crate::common;
use crate::common::{
    api_key_headers, member_headers, outsider_headers, send, user_headers, TestResult,
};
use async_trait::async_trait;
use axum::http::{Method, StatusCode};
use ou_cache::LocalCacheBackend;
use ou_config::EnvSource;
use ou_db_pg::server_products::{ProductKey, SERVER_PRODUCTS_ENV_VAR};
use ou_db_pg::{ModelEventEmitters, PgService, PgServiceConfig, SqlxPgExecutor};
use ou_domain_platform::pg_store::PgPlatformStore;
use ou_domain_platform::security_own_load_balancers::{DnsResolution, OwnLoadBalancerDnsResolver};
use ou_domain_platform::security_trusted_proxies::{clear_cache, read_sources};
use ou_domain_platform::state::{PlatformConfig, PlatformDomainState};
use ou_http_kit::ssrf::SsrfPolicy;
use ou_security::CacheRateLimitStore;
use serde_json::{json, Value};
use sqlx::PgPool;
use std::collections::HashMap;
use std::sync::Arc;
use uuid::Uuid;

#[derive(Debug, Default)]
struct FakeDns {
    records: HashMap<String, Vec<String>>,
}

impl FakeDns {
    fn with(mut self, host: &str, ips: &[&str]) -> Self {
        self.records.insert(
            host.to_ascii_lowercase(),
            ips.iter().map(|ip| (*ip).to_string()).collect(),
        );
        self
    }
}

#[async_trait]
impl OwnLoadBalancerDnsResolver for FakeDns {
    async fn lookup(&self, hostname: &str) -> DnsResolution {
        match self.records.get(&hostname.to_ascii_lowercase()) {
            Some(addresses) => DnsResolution {
                addresses: addresses.clone(),
                is_resolved: true,
            },
            None => DnsResolution {
                addresses: Vec::new(),
                is_resolved: true,
            },
        }
    }
}

fn pg_state(
    pool: &PgPool,
    dns: Option<Arc<dyn OwnLoadBalancerDnsResolver>>,
    env_vars: &[(&str, &str)],
) -> Arc<PlatformDomainState> {
    let config = PlatformConfig::default();
    let store = Arc::new(PgPlatformStore::new(pool.clone(), &config));
    let cache = Arc::new(LocalCacheBackend::new(1024));
    let service = Arc::new(PgService::new(
        Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
        PgServiceConfig::default(),
    ));
    let env = EnvSource::from_pairs(
        env_vars
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string())),
    );
    let mut state = PlatformDomainState::for_server(
        config,
        store,
        Arc::new(CacheRateLimitStore::new(Arc::clone(&cache))),
        cache,
        ModelEventEmitters::recording(),
        &env,
    )
    .with_hooked_service(service);
    if let Some(dns) = dns {
        state = state.with_own_load_balancer_dns(dns);
    }
    Arc::new(state)
}

async fn seed_project(pool: &PgPool) -> TestResult<Uuid> {
    let project_id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Project" ("_id", "name", "slug", "version", "createdByActorType", "createdAt", "updatedAt")
           VALUES ($1, 'Trusted Proxies', $2, 1, 'System', NOW(), NOW())"#,
    )
    .bind(project_id)
    .bind(format!("trusted-proxies-{}", project_id.simple()))
    .execute(pool)
    .await?;
    Ok(project_id)
}

async fn seed_cloud_connection(
    pool: &PgPool,
    project_id: Uuid,
    name: &str,
    provider: &str,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, $3, $4, '', '{}'::jsonb)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(provider)
    .execute(pool)
    .await?;
    Ok(id)
}

#[allow(clippy::too_many_arguments)]
async fn seed_cloud_resource(
    pool: &PgPool,
    project_id: Uuid,
    connection_id: Uuid,
    provider: &str,
    resource_type: &str,
    region: &str,
    name: &str,
    provider_resource_id: &str,
    properties: Value,
    endpoints: Value,
    relationships: Value,
) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "CloudResource" (
               "_id", "version", "projectId", "name", "slug", "resourceIdentifier", "cloudResourceKind",
               "cloudProvider", "cloudResourceType", "cloudAccountId", "cloudRegion",
               "cloudProperties", "cloudEndpoints", "cloudRelationships",
               "providerResourceId", "cloudConnectionId", "isArchived"
           ) VALUES ($1, 1, $2, $3, $4, $5, 'resource', $6, $7, '111111111111', $8, $9, $10, $11, $12, $13, FALSE)"#,
    )
    .bind(id)
    .bind(project_id)
    .bind(name)
    .bind(format!("res-{}", id.simple()))
    .bind(format!("ident-{}", id.simple()))
    .bind(provider)
    .bind(resource_type)
    .bind(region)
    .bind(properties)
    .bind(endpoints)
    .bind(relationships)
    .bind(provider_resource_id)
    .bind(connection_id)
    .execute(pool)
    .await?;
    Ok(id)
}

#[tokio::test]
async fn automatic_trusted_proxies_discovers_edges_own_load_balancers_gfe_and_pass_on() -> TestResult
{
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    clear_cache();

    let project_id = seed_project(&pool).await?;
    let project_str = project_id.to_string();
    let user_id = Uuid::new_v4().to_string();

    // Seed a Cloudflare SecurityEventConnection with lowercase provider ("cloudflare").
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("_id", "version", "projectId", "name", "provider", "secrets", "config")
           VALUES ($1, 1, $2, 'Edge CF', 'cloudflare', '', '{}'::jsonb)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project_id)
    .execute(&pool)
    .await?;

    let aws_conn = seed_cloud_connection(&pool, project_id, "Prod AWS", "aws").await?;
    let gcp_conn = seed_cloud_connection(&pool, project_id, "Prod GCP", "gcp").await?;
    let azure_conn = seed_cloud_connection(&pool, project_id, "Prod Azure", "azure").await?;

    // 1. AWS ALB (internet-facing, private IPs read + DNS resolved)
    seed_cloud_resource(
        &pool,
        project_id,
        aws_conn,
        "aws",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        "us-east-1",
        "prod-alb",
        "arn:aws:elasticloadbalancing:us-east-1:111111111111:loadbalancer/app/prod-alb/1234567890abcdef",
        json!({
            "Type": "application",
            "Scheme": "internet-facing",
            "Subnets": ["subnet-1"],
            "InterfaceSubnets": ["subnet-1"],
            "InterfaceAddresses": ["10.1.0.10"],
            "InterfacesRead": true
        }),
        json!(["prod-alb.us-east-1.elb.amazonaws.com"]),
        json!([]),
    )
    .await?;

    // 2. AWS Classic Load Balancer (HTTP-only -> trusted)
    seed_cloud_resource(
        &pool,
        project_id,
        aws_conn,
        "aws",
        "AWS::ElasticLoadBalancing::LoadBalancer",
        "us-east-1",
        "classic-http",
        "classic-http",
        json!({
            "Scheme": "internet-facing",
            "Listeners": ["HTTPS:443->HTTP:80"],
            "Subnets": ["subnet-1"],
            "InterfaceSubnets": ["subnet-1"],
            "InterfaceAddresses": ["10.1.0.20"],
            "InterfacesRead": true
        }),
        json!(["classic-http.us-east-1.elb.amazonaws.com"]),
        json!([]),
    )
    .await?;

    // 3. AWS Classic Load Balancer (TCP listener -> pass-on, never trusted)
    seed_cloud_resource(
        &pool,
        project_id,
        aws_conn,
        "aws",
        "AWS::ElasticLoadBalancing::LoadBalancer",
        "us-east-1",
        "classic-tcp",
        "classic-tcp",
        json!({
            "Scheme": "internet-facing",
            "Listeners": ["TCP:443->TCP:443"],
            "SubnetCidrBlocks": ["10.3.0.0/24"]
        }),
        json!(["classic-tcp.us-east-1.elb.amazonaws.com"]),
        json!([]),
    )
    .await?;

    // 4. AWS NLB (client IP preservation off -> pass-on, own private address)
    seed_cloud_resource(
        &pool,
        project_id,
        aws_conn,
        "aws",
        "AWS::ElasticLoadBalancingV2::LoadBalancer",
        "us-east-1",
        "prod-nlb",
        "arn:aws:elasticloadbalancing:us-east-1:111111111111:loadbalancer/net/prod-nlb/fedcba0987654321",
        json!({
            "Type": "network",
            "Scheme": "internet-facing",
            "ClientIpPreservation": "Off",
            "TargetGroupsWithoutClientIp": ["api-tg"],
            "Subnets": ["subnet-2"],
            "InterfaceSubnets": ["subnet-2"],
            "InterfaceAddresses": ["10.2.0.9"],
            "InterfacesRead": true
        }),
        json!([]),
        json!([]),
    )
    .await?;

    // 5a. GCP Global Application Load Balancer (brings Google front ends)
    seed_cloud_resource(
        &pool,
        project_id,
        gcp_conn,
        "gcp",
        "compute.googleapis.com/ForwardingRule",
        "global",
        "gcp-global-alb",
        "//compute.googleapis.com/projects/acme-prod/global/forwardingRules/gcp-global-alb",
        json!({
            "IPAddress": "34.100.20.2",
            "loadBalancingScheme": "EXTERNAL_MANAGED"
        }),
        json!([]),
        json!([{
            "kind": "routes-to",
            "target": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/targetHttpsProxies/global-web",
            "targetType": "compute.googleapis.com/TargetHttpsProxy"
        }]),
    )
    .await?;

    // 5b. GCP Regional Application Load Balancer + proxy-only subnetwork
    seed_cloud_resource(
        &pool,
        project_id,
        gcp_conn,
        "gcp",
        "compute.googleapis.com/ForwardingRule",
        "us-central1",
        "gcp-alb-fr",
        "//compute.googleapis.com/projects/acme-prod/regions/us-central1/forwardingRules/gcp-alb-fr",
        json!({
            "IPAddress": "34.100.20.1",
            "loadBalancingScheme": "EXTERNAL_MANAGED",
            "network": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/networks/vpc-prod"
        }),
        json!([]),
        json!([{
            "kind": "routes-to",
            "target": "https://www.googleapis.com/compute/v1/projects/acme-prod/regions/us-central1/targetHttpsProxies/web-proxy",
            "targetType": "compute.googleapis.com/TargetHttpsProxy"
        }]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        gcp_conn,
        "gcp",
        "compute.googleapis.com/Subnetwork",
        "us-central1",
        "gcp-proxy-subnet",
        "//compute.googleapis.com/projects/acme-prod/regions/us-central1/subnetworks/gcp-proxy-subnet",
        json!({
            "purpose": "REGIONAL_MANAGED_PROXY",
            "ipCidrRange": "10.129.0.0/23",
            "network": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/networks/vpc-prod"
        }),
        json!([]),
        json!([]),
    )
    .await?;

    // 6. Azure Application Gateway (HTTP-only -> trusted public IP + dedicated subnet)
    let sub_id = "0f3a8b2c-1d4e-4f5a-9b6c-7d8e9f0a1b2c";
    let http_subnet_lower = format!(
        "/subscriptions/{sub_id}/resourcegroups/rg/providers/microsoft.network/virtualnetworks/vnet/subnets/agw-http"
    );
    let http_subnet_mixed = format!(
        "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/virtualNetworks/vnet/subnets/agw-http"
    );
    let http_agw_id = format!(
        "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/applicationGateways/agw-http"
    );
    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/applicationGateways",
        "eastus",
        "agw-http",
        &http_agw_id,
        json!({
            "layer4ListenerCount": 0
        }),
        json!([]),
        json!([{
            "kind": "runs-in",
            "target": http_subnet_lower,
            "targetType": "Microsoft.Network/virtualNetworks/subnets"
        }]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/virtualNetworks/subnets",
        "eastus",
        "agw-http-subnet",
        &http_subnet_mixed,
        json!({
            "addressPrefixes": ["10.50.1.0/24"]
        }),
        json!([]),
        json!([]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/publicIPAddresses",
        "eastus",
        "agw-http-pip",
        &format!(
            "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/publicIPAddresses/agw-http-pip"
        ),
        json!({}),
        json!(["20.30.40.50"]),
        json!([{
            "kind": "attached-to",
            "target": http_agw_id
        }]),
    )
    .await?;

    // 7. Azure Application Gateway with TCP/TLS listener -> pass-on (both public IP & subnet excluded!)
    let tcp_subnet_id = format!(
        "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/virtualNetworks/vnet/subnets/agw-tcp"
    );
    let tcp_agw_id = format!(
        "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/applicationGateways/agw-tcp"
    );
    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/applicationGateways",
        "eastus",
        "agw-tcp",
        &tcp_agw_id,
        json!({
            "layer4ListenerCount": 1
        }),
        json!([]),
        json!([{
            "kind": "runs-in",
            "target": tcp_subnet_id,
            "targetType": "Microsoft.Network/virtualNetworks/subnets"
        }]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/virtualNetworks/subnets",
        "eastus",
        "agw-tcp-subnet",
        &tcp_subnet_id,
        json!({
            "addressPrefixes": ["10.50.2.0/24"]
        }),
        json!([]),
        json!([]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        azure_conn,
        "azure",
        "Microsoft.Network/publicIPAddresses",
        "eastus",
        "agw-tcp-pip",
        &format!(
            "/subscriptions/{sub_id}/resourceGroups/RG/providers/Microsoft.Network/publicIPAddresses/agw-tcp-pip"
        ),
        json!({}),
        json!(["20.30.40.99"]),
        json!([{
            "kind": "attached-to",
            "target": tcp_agw_id
        }]),
    )
    .await?;

    let dns = Arc::new(
        FakeDns::default()
            .with("prod-alb.us-east-1.elb.amazonaws.com", &["52.10.20.30"])
            .with("classic-http.us-east-1.elb.amazonaws.com", &["52.10.20.40"]),
    );
    let state = pg_state(&pool, Some(dns), &[]);
    let router = common::router(state);

    let owner = user_headers(&user_id, &project_str);
    let resp = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &owner,
        None,
    )
    .await?;
    assert_eq!(resp.status, StatusCode::OK);
    assert_eq!(
        resp.header("cache-control"),
        Some("no-store, no-cache, must-revalidate")
    );

    let body = resp.json()?;
    assert_eq!(body["areLoadBalancersRead"], json!(true));
    assert_eq!(body["areLoadBalancersComplete"], json!(true));

    // Edge: Cloudflare detected despite lowercase 'cloudflare' provider.
    let edges = body["edges"].as_array().ok_or("edges must be array")?;
    assert_eq!(edges.len(), 1);
    assert_eq!(edges[0]["name"], json!("Cloudflare"));
    assert!(edges[0]["rangeCount"].as_u64().unwrap_or(0) >= 15);

    // Trusted load balancers: AWS ALB, AWS Classic HTTP, GCP ALB, GCP proxy-only subnet, Azure HTTP PIP + subnet.
    let lbs = body["loadBalancers"]
        .as_array()
        .ok_or("loadBalancers must be array")?;
    let lb_by_name = |name: &str| lbs.iter().find(|lb| lb["name"].as_str() == Some(name));

    let alb = lb_by_name("prod-alb").ok_or("missing prod-alb")?;
    assert_eq!(alb["kind"], json!("aws-application-load-balancer"));
    assert_eq!(alb["where"], json!("Prod AWS"));
    assert_eq!(alb["arePrivateAddressesUnread"], json!(false));
    let alb_addrs: Vec<&str> = alb["addresses"]
        .as_array()
        .ok_or("alb addresses")?
        .iter()
        .filter_map(Value::as_str)
        .collect();
    assert!(alb_addrs.contains(&"10.1.0.10"), "{alb_addrs:?}");
    assert!(alb_addrs.contains(&"52.10.20.30"), "{alb_addrs:?}");

    assert!(lb_by_name("classic-http").is_some());
    assert!(lb_by_name("classic-tcp").is_none());
    assert!(lb_by_name("gcp-global-alb").is_some());
    assert!(lb_by_name("gcp-alb-fr").is_some());
    assert!(lb_by_name("gcp-proxy-subnet").is_some());
    // Azure App Gateway PIP and dedicated subnet both take the gateway's name ("agw-http").
    assert!(lbs.iter().any(|lb| {
        lb["kind"] == "azure-application-gateway"
            && lb["name"] == "agw-http"
            && lb["addresses"] == json!(["20.30.40.50"])
    }));
    assert!(lbs.iter().any(|lb| {
        lb["kind"] == "azure-application-gateway-subnet"
            && lb["name"] == "agw-http"
            && lb["addresses"] == json!(["10.50.1.0/24"])
    }));
    // TCP Azure App Gateway public IP and subnet MUST NOT be trusted.
    assert!(lb_by_name("agw-tcp").is_none());
    assert!(lb_by_name("agw-tcp-pip").is_none());

    // Google front ends trusted (GCP global ALB present, no global TCP/SSL proxy).
    assert_eq!(body["googleFrontEnds"]["isTrusted"], json!(true));
    assert_eq!(body["googleFrontEnds"]["withheldBy"], json!([]));

    // Pass-on load balancers: AWS Classic TCP, AWS NLB, Azure TCP App Gateway.
    let pass_on = body["passOnLoadBalancers"]
        .as_array()
        .ok_or("passOnLoadBalancers must be array")?;
    assert!(pass_on
        .iter()
        .any(|lb| lb["name"] == "classic-tcp" && lb["kind"] == "aws-classic-load-balancer"));
    assert!(pass_on.iter().any(|lb| {
        lb["name"] == "prod-nlb"
            && lb["kind"] == "aws-network-load-balancer"
            && lb["ranges"] == json!(["10.2.0.9"])
    }));
    assert!(pass_on.iter().any(|lb| {
        lb["name"] == "agw-tcp"
            && lb["kind"] == "azure-application-gateway"
            && lb["ranges"].as_array().is_some_and(|r| {
                r.contains(&json!("10.50.2.0/24")) && r.contains(&json!("20.30.40.99"))
            })
    }));

    // Now add a GCP Global TCP Proxy (withholds GFE) AND Regional TCP Proxy (untrusts shared regional proxy-only subnet)!
    seed_cloud_resource(
        &pool,
        project_id,
        gcp_conn,
        "gcp",
        "compute.googleapis.com/ForwardingRule",
        "global",
        "gcp-global-tcp-proxy",
        "//compute.googleapis.com/projects/acme-prod/global/forwardingRules/gcp-global-tcp-proxy",
        json!({
            "IPAddress": "34.100.20.98",
            "loadBalancingScheme": "EXTERNAL_MANAGED"
        }),
        json!([]),
        json!([{
            "kind": "routes-to",
            "target": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/targetTcpProxies/global-tcp"
        }]),
    )
    .await?;

    seed_cloud_resource(
        &pool,
        project_id,
        gcp_conn,
        "gcp",
        "compute.googleapis.com/ForwardingRule",
        "us-central1",
        "gcp-tcp-proxy",
        "//compute.googleapis.com/projects/acme-prod/regions/us-central1/forwardingRules/gcp-tcp-proxy",
        json!({
            "IPAddress": "34.100.20.99",
            "loadBalancingScheme": "EXTERNAL_MANAGED",
            "network": "https://www.googleapis.com/compute/v1/projects/acme-prod/global/networks/vpc-prod"
        }),
        json!([]),
        json!([{
            "kind": "routes-to",
            "target": "https://www.googleapis.com/compute/v1/projects/acme-prod/regions/us-central1/targetTcpProxies/tcp-proxy"
        }]),
    )
    .await?;

    let resp2 = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &owner,
        None,
    )
    .await?;
    assert_eq!(resp2.status, StatusCode::OK);
    let body2 = resp2.json()?;
    assert_eq!(body2["googleFrontEnds"]["isTrusted"], json!(false));
    assert_eq!(
        body2["googleFrontEnds"]["withheldBy"][0]["name"],
        json!("gcp-global-tcp-proxy")
    );
    assert!(
        !body2["loadBalancers"]
            .as_array()
            .ok_or("loadBalancers")?
            .iter()
            .any(|lb| lb["name"] == "gcp-proxy-subnet"),
        "shared proxy-only subnet must not remain trusted"
    );
    assert!(
        body2["passOnLoadBalancers"]
            .as_array()
            .ok_or("passOnLoadBalancers")?
            .iter()
            .any(|lb| lb["name"] == "gcp-tcp-proxy" && lb["ranges"] == json!(["10.129.0.0/23"])),
        "GCP TCP proxy must untrust the shared proxy-only subnet"
    );

    // Check `read_sources`: untrusted overrides private & listed; securityTrustOwnLoadBalancers switch works.
    clear_cache();
    sqlx::query(
        r#"UPDATE "Project"
           SET "securityTrustedProxies" = '10.2.0.9, 198.51.100.1',
               "securityTrustPrivateAddresses" = TRUE,
               "securityTrustOwnLoadBalancers" = TRUE
           WHERE "_id" = $1"#,
    )
    .bind(project_id)
    .execute(&pool)
    .await?;
    let (sources, complete) = read_sources(&pool, &SsrfPolicy::default(), project_id).await;
    assert!(complete);
    assert_eq!(
        sources.reason_of("10.1.0.10").map(|r| r.source),
        Some("own-load-balancer")
    );
    assert_eq!(
        sources.reason_of("20.30.40.50").map(|r| r.source),
        Some("own-load-balancer")
    );
    assert_eq!(
        sources.reason_of("198.51.100.1").map(|r| r.source),
        Some("listed")
    );
    // Pass-on Classic TCP LB subnet is NEVER trusted even though private!
    assert_eq!(sources.reason_of("10.3.0.5"), None);
    // Pass-on NLB IP is NEVER trusted even though listed AND private!
    assert_eq!(sources.reason_of("10.2.0.9"), None);
    // Pass-on Azure TCP App Gateway subnet is NEVER trusted even though private!
    assert_eq!(sources.reason_of("10.50.2.15"), None);
    // Google front ends are withheld because gcp-tcp-proxy exists!
    assert_eq!(sources.reason_of("35.191.1.2"), None);

    // Turning off securityTrustOwnLoadBalancers drops own_load_balancers while keeping untrusted!
    clear_cache();
    sqlx::query(r#"UPDATE "Project" SET "securityTrustOwnLoadBalancers" = FALSE WHERE "_id" = $1"#)
        .bind(project_id)
        .execute(&pool)
        .await?;
    let (sources_off, complete_off) = read_sources(&pool, &SsrfPolicy::default(), project_id).await;
    assert!(complete_off);
    assert!(sources_off.own_load_balancers.is_empty());
    assert!(sources_off.google_front_ends.is_empty());
    assert_eq!(sources_off.reason_of("20.30.40.50"), None);
    assert_eq!(sources_off.reason_of("10.2.0.9"), None);

    Ok(())
}

#[tokio::test]
async fn automatic_trusted_proxies_enforces_rbac_and_auth_refusals() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let project_id = seed_project(&pool).await?;
    let project_str = project_id.to_string();

    let state = pg_state(&pool, None, &[]);
    let router = common::router(state);

    // Signed-out -> 401
    let anon = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &[],
        None,
    )
    .await?;
    assert_eq!(anon.status, StatusCode::UNAUTHORIZED);

    // Outsider -> 422
    let outsider_id = Uuid::new_v4().to_string();
    let outsider = outsider_headers(&outsider_id, &project_str);
    let out_resp = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &outsider,
        None,
    )
    .await?;
    assert_eq!(out_resp.status, StatusCode::UNPROCESSABLE_ENTITY);

    // API key -> 422 (human signed-in member required)
    let api_key = api_key_headers(&project_str);
    let key_resp = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &api_key,
        None,
    )
    .await?;
    assert_eq!(key_resp.status, StatusCode::UNPROCESSABLE_ENTITY);

    // Roleless member -> 200 with areLoadBalancersRead: false (cannot read CloudResource)
    let roleless_id = Uuid::new_v4().to_string();
    let roleless = member_headers(&roleless_id, &project_str, "");
    let roleless_resp = send(
        &router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &roleless,
        None,
    )
    .await?;
    assert_eq!(roleless_resp.status, StatusCode::OK);
    let body = roleless_resp.json()?;
    assert_eq!(body["areLoadBalancersRead"], json!(false));
    assert_eq!(body["loadBalancers"], json!([]));
    assert_eq!(body["passOnLoadBalancers"], json!([]));
    assert_eq!(body["googleFrontEnds"], Value::Null);

    // Product SecurityEvents disabled -> refused
    let off_state = pg_state(&pool, None, &[(SERVER_PRODUCTS_ENV_VAR, "monitors")]);
    let off_router = common::router(off_state);
    let owner_id = Uuid::new_v4().to_string();
    let owner = user_headers(&owner_id, &project_str);
    let off_resp = send(
        &off_router,
        Method::POST,
        "/api/security-trusted-proxies/automatic",
        &owner,
        None,
    )
    .await?;
    assert_ne!(off_resp.status, StatusCode::OK);
    let _ = ProductKey::SecurityEvents;

    Ok(())
}
