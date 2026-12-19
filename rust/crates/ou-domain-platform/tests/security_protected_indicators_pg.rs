//! Everything a project protects of its domains, URLs and files, which no block may touch (Node's
//! `SecurityProtectedIndicators`): on the test PostgreSQL, through the `SecurityBlock` hooks. The
//! project's own list, OneUptime's own host, the endpoint products' services, a monitor's host, a
//! status page's domain, a verified domain, a cloud DNS name and zone, and the empty file each
//! protect a value; a source that cannot be read refuses the block rather than risk cutting the
//! project off from its own services.

use ou_db_pg::{
    DbError, InteractionProps, PgHookRegistry, PgService, PgServiceConfig, PlanType,
    SqlxPgExecutor, UserGlobalAccessPermission, UserPermission, UserTenantAccessPermission,
};
use ou_domain_platform::security_data_hooks::{register_model_hooks, SecurityDataHookDeps};
use ou_domain_platform::security_protected_addresses::ProtectedAddresses;
use ou_http_kit::ssrf::SsrfPolicy;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "31111111-1111-4111-8111-111111111111";
const ADA: &str = "34444444-4444-4444-8444-444444444444";
/// Where this OneUptime is (`HOST`), and the host its status pages point their DNS at.
const HOST: &str = "oneuptime.example.com";
const STATUS_PAGE_CNAME: &str = "statuspages.example-cname.net";

/// A project that protects every name under corp.example and its installer's hash, whose monitor
/// Shop checks shop.acme-store.com, whose status page Public Status is at
/// status.pages.example.net, which verified example.org, whose cloud inventory holds an EC2
/// instance web at api.example.net and the DNS zone zone.example.io, and which connected
/// Microsoft Defender.
async fn project(pool: &PgPool) -> TestResult {
    let project = Uuid::parse_str(PROJECT)?;
    sqlx::query(r#"INSERT INTO "Project" ("_id", "version", "name", "slug") VALUES ($1, 1, 'Acme', 'acme')"#)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(r#"INSERT INTO "User" ("_id", "version", "email", "slug") VALUES ($1::uuid, 1, 'ada@example.com', 'ada')"#)
        .bind(ADA)
        .execute(pool)
        .await?;
    for (kind, value, description) in [
        ("Domain", "*.corp.example", "Corp"),
        ("File Hash", "0123456789abcdef0123456789abcdef", "Installer"),
    ] {
        sqlx::query(
            r#"INSERT INTO "SecurityProtectedEntity" ("_id", "version", "projectId", "entityType",
                   "value", "description")
               VALUES ($1, 1, $2, $3, $4, $5)"#,
        )
        .bind(Uuid::new_v4())
        .bind(project)
        .bind(kind)
        .bind(value)
        .bind(description)
        .execute(pool)
        .await?;
    }
    let status = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "MonitorStatus" ("_id", "version", "projectId", "name", "slug", "color", "priority")
           VALUES ($1, 1, $2, 'Operational', 'operational', '#00ff00', 1)"#,
    )
    .bind(status)
    .bind(project)
    .execute(pool)
    .await?;
    sqlx::query(
        r#"INSERT INTO "Monitor" ("_id", "version", "projectId", "name", "slug", "monitorType",
               "currentMonitorStatusId", "monitorSteps")
           VALUES ($1, 1, $2, 'Shop', 'shop', 'Website', $3, $4)"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(status)
    .bind(json!({
        "_type": "MonitorSteps",
        "value": { "monitorStepsInstanceArray": [{
            "_type": "MonitorStep",
            "value": { "monitorDestination": { "_type": "URL", "value": "https://shop.acme-store.com/health" } }
        }] }
    }))
    .execute(pool)
    .await?;
    let (verified, pages, page) = (Uuid::new_v4(), Uuid::new_v4(), Uuid::new_v4());
    for (domain, name, is_verified) in [
        (verified, "example.org", true),
        (pages, "pages.example.net", false),
    ] {
        sqlx::query(
            r#"INSERT INTO "Domain" ("_id", "version", "projectId", "domain", "domainVerificationText",
                   "isVerified", "slug")
               VALUES ($1, 1, $2, $3, $4, $5, $6)"#,
        )
        .bind(domain)
        .bind(project)
        .bind(name)
        .bind(format!("verify-{}", domain.simple()))
        .bind(is_verified)
        .bind(format!("domain-{}", domain.simple()))
        .execute(pool)
        .await?;
    }
    sqlx::query(r#"INSERT INTO "StatusPage" ("_id", "version", "projectId", "name", "slug") VALUES ($1, 1, $2, 'Public Status', 'public-status')"#)
        .bind(page)
        .bind(project)
        .execute(pool)
        .await?;
    sqlx::query(
        r#"INSERT INTO "StatusPageDomain" ("_id", "version", "projectId", "domainId", "statusPageId",
               "subdomain", "fullDomain", "cnameVerificationToken")
           VALUES ($1, 1, $2, $3, $4, 'status', 'status.pages.example.net', 'token')"#,
    )
    .bind(Uuid::new_v4())
    .bind(project)
    .bind(pages)
    .bind(page)
    .execute(pool)
    .await?;
    // Microsoft Defender with blocking on, which holds a block of a domain, a URL or a file on
    // every machine.
    sqlx::query(
        r#"INSERT INTO "SecurityEventConnection" ("version", "projectId", "name", "provider",
               "config", "secrets", "createdByActorType")
           VALUES (1, $1, 'Defender', 'microsoft-defender-xdr', '{"blockIndicators": true}', '{}',
                   'System')"#,
    )
    .bind(project)
    .execute(pool)
    .await?;
    for (name, provider, kind, endpoints) in [
        (
            "web",
            "aws",
            "AWS::EC2::Instance",
            json!(["api.example.net"]),
        ),
        (
            "zone.example.io",
            "azure",
            "Microsoft.Network/dnszones",
            json!([]),
        ),
    ] {
        sqlx::query(
            r#"INSERT INTO "CloudResource" ("version", "projectId", "name", "slug", "resourceIdentifier",
                   "cloudProvider", "cloudResourceType", "providerResourceId", "cloudEndpoints",
                   "inventoriedAt")
               VALUES (1, $1, $2, $3, $3, $4, $5, $3, $6, now())"#,
        )
        .bind(project)
        .bind(name)
        .bind(format!("resource-{}", Uuid::new_v4().simple()))
        .bind(provider)
        .bind(kind)
        .bind(endpoints)
        .execute(pool)
        .await?;
    }
    Ok(())
}

fn service(pool: &PgPool) -> Result<PgService, Box<dyn std::error::Error>> {
    let mut hooks = PgHookRegistry::new();
    register_model_hooks(
        &mut hooks,
        &SecurityDataHookDeps::new(Some(pool.clone()), None).with_protected_addresses(Arc::new(
            ProtectedAddresses::new(pool.clone(), "", SsrfPolicy::default())
                .with_oneuptime_hosts(HOST, STATUS_PAGE_CNAME),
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

/// Ada, a Security Member of the project, who may block but may not read its monitors, status
/// pages or cloud resources.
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
async fn a_block_of_a_domain_a_url_or_a_file_the_project_holds_is_refused_saying_what_holds_it(
) -> TestResult {
    let Some((_database, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    project(&pool).await?;
    let service = service(&pool)?;

    for (value, as_oneuptime, as_ada) in [
        (
            "evil.corp.example",
            "*.corp.example is on your Protected Entities list.",
            "*.corp.example is on your Protected Entities list.",
        ),
        (
            "oneuptime.example.com",
            "oneuptime.example.com is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime.",
            "oneuptime.example.com is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime.",
        ),
        (
            "example-cname.net",
            "Blocking example-cname.net would also block statuspages.example-cname.net. statuspages.example-cname.net is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime.",
            "Blocking example-cname.net would also block statuspages.example-cname.net. statuspages.example-cname.net is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime.",
        ),
        (
            "microsoft.com",
            "Blocking microsoft.com would also block security.microsoft.com. security.microsoft.com is Microsoft Defender's own address: blocking it would cut your machines off from Microsoft Defender.",
            "Blocking microsoft.com would also block security.microsoft.com. security.microsoft.com is Microsoft Defender's own address: blocking it would cut your machines off from Microsoft Defender.",
        ),
        (
            "acme-store.com",
            "Blocking acme-store.com would also block shop.acme-store.com. shop.acme-store.com is the host your monitor Shop checks.",
            // Ada may not read the project's monitors: she is told only that it is its own.
            "Blocking acme-store.com would also block shop.acme-store.com. shop.acme-store.com is one of your project's own domains.",
        ),
        (
            "https://status.pages.example.net/incidents",
            "https://status.pages.example.net/incidents is part of status.pages.example.net. status.pages.example.net is the domain of your status page Public Status.",
            "https://status.pages.example.net/incidents is part of status.pages.example.net. status.pages.example.net is one of your project's own domains.",
        ),
        (
            "a.b.example.org",
            "a.b.example.org is part of example.org. example.org is a domain your project verified it owns.",
            "a.b.example.org is part of example.org. example.org is a domain your project verified it owns.",
        ),
        (
            "api.example.net",
            "api.example.net is the address of EC2 Instance web.",
            "api.example.net is one of your project's own domains.",
        ),
        (
            "www.zone.example.io",
            "www.zone.example.io is part of zone.example.io. zone.example.io is the address of DNS Zone zone.example.io.",
            "www.zone.example.io is part of zone.example.io. zone.example.io is one of your project's own domains.",
        ),
        (
            "d41d8cd98f00b204e9800998ecf8427e",
            "d41d8cd98f00b204e9800998ecf8427e is the hash of an empty file: blocking it would block every empty file on every machine.",
            "d41d8cd98f00b204e9800998ecf8427e is the hash of an empty file: blocking it would block every empty file on every machine.",
        ),
        (
            "0123456789ABCDEF0123456789ABCDEF",
            "0123456789abcdef0123456789abcdef is on your Protected Entities list.",
            "0123456789abcdef0123456789abcdef is on your Protected Entities list.",
        ),
    ] {
        assert_eq!(block(&service, value, &oneuptime()).await, as_oneuptime, "{value}");
        assert_eq!(block(&service, value, &ada()).await, as_ada, "{value}");
    }

    // What nothing protects is blocked: a domain, a URL and a file.
    for value in [
        "evil.example",
        "https://phish.example/login",
        "fedcba9876543210fedcba9876543210",
    ] {
        assert_eq!(
            block(&service, value, &ada()).await,
            format!("blocked {value}")
        );
    }

    // While a source of what the project protects cannot be read, no block of a domain is made:
    // the one it would protect may be among what could not be read.
    sqlx::query(r#"ALTER TABLE "StatusPageDomain" RENAME TO "StatusPageDomainMoved""#)
        .execute(&pool)
        .await?;
    let refused = block(&service, "other.example", &ada()).await;
    assert!(
        refused.starts_with("OneUptime could not check whether other.example"),
        "{refused}"
    );
    // What is protected is still refused as protected: a source read before it says so.
    assert_eq!(
        block(&service, "oneuptime.example.com", &oneuptime()).await,
        "oneuptime.example.com is OneUptime's own address: blocking it would cut your machines and agents off from OneUptime."
    );
    let stored: i64 = sqlx::query_scalar(r#"SELECT COUNT(*) FROM "SecurityBlock""#)
        .fetch_one(&pool)
        .await?;
    assert_eq!(stored, 3);
    Ok(())
}
