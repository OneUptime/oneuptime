//! `/api/ingress/certificates`, as Node's IngressCertificates answers it.

use std::sync::Arc;

use axum::body::Body;
use axum::http::Request;
use axum::Router;
use http_body_util::BodyExt;
use ou_app::ingress::{
    is_internal_record_domain, is_valid_domain, read_etag, router, strip_port, CertificateReader,
    CertificateSet, IngressCertificate, NDJSON_CONTENT_TYPE, PATH,
};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, WrongClusterKeyLimit,
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;

use crate::support::{insert_unchecked, post_json, send, unreachable_pool, TestResult, LIMIT};

const SECRET: &str = concat!("ingress-test-", "encryption-key");
const CLUSTER: &str = concat!("ingress-test-", "cluster-key");

#[test]
fn the_request_names_a_set_and_the_copy_it_has() {
    assert_eq!(
        CertificateSet::read(&json!({"set": "primary-host"})),
        Ok(CertificateSet::PrimaryHost)
    );
    assert_eq!(
        CertificateSet::read(&json!({"set": "custom-domains"})),
        Ok(CertificateSet::CustomDomains)
    );
    assert_eq!(
        CertificateSet::read(&json!({"set": 1})),
        Err("Name the set of certificates: primary-host or custom-domains.".to_string())
    );
    assert_eq!(read_etag(&json!({"etag": "abc"})), "abc");
    assert_eq!(read_etag(&json!({"etag": 1})), "");
}

#[test]
fn domains_are_read_as_node_reads_them() {
    assert!(is_internal_record_domain(
        " __OneUptime_acme_account_key__ "
    ));
    assert!(is_internal_record_domain("__oneuptime_anything"));
    assert!(!is_internal_record_domain("example.com"));
    for (domain, valid) in [
        ("example.com", true),
        ("a-b.example.co", true),
        ("localhost", false),
        ("", false),
        ("-a.example.com", false),
        ("a-.example.com", false),
        ("a..example.com", false),
        ("example.c", false),
        ("example.c0m", false),
        ("a_b.example.com", false),
    ] {
        assert_eq!(is_valid_domain(domain), valid, "{domain}");
    }
    assert!(!is_valid_domain(&format!("{}.com", "a".repeat(64))));
    assert!(!is_valid_domain(&format!("{}.com", "a.".repeat(126))));
    for (host, stripped) in [
        ("example.com:443", "example.com"),
        (" example.com ", "example.com"),
        ("[::1]:80", "[::1]"),
        ("[::1", "[::1"),
        ("a:b:c", "a:b:c"),
    ] {
        assert_eq!(strip_port(host), stripped, "{host}");
    }
}

fn pem(label: &str, domain: &str) -> String {
    format!("-----BEGIN {label}-----\n{domain}\n-----END {label}-----\n")
}

fn certificate(domain: &str) -> IngressCertificate {
    IngressCertificate {
        domain: domain.to_string(),
        certificate: pem("CERTIFICATE", domain),
        key: pem("PRIVATE KEY", domain),
    }
}

async fn add_acme(
    pool: &PgPool,
    domain: &str,
    certificate: &str,
    key: &str,
    deleted: bool,
) -> TestResult {
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate" ("version", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt", "deletedAt")
           VALUES (1, $1, $2, $3, now(), now() + interval '90 days', CASE WHEN $4 THEN now() END)"#,
    )
    .bind(domain)
    .bind(certificate)
    .bind(key)
    .bind(deleted)
    .execute(pool)
    .await?;
    Ok(())
}

fn quoted(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

async fn add_uploaded(
    pool: &PgPool,
    table: &str,
    owner: &str,
    domain: &str,
    certificate: Option<&str>,
    key: Option<&str>,
    custom: bool,
) -> TestResult {
    let value = |text: Option<&str>| text.map_or("NULL".to_string(), quoted);
    insert_unchecked(
        pool,
        &format!(
            r#"INSERT INTO "{table}" ("version", "projectId", "domainId", "{owner}", "subdomain", "fullDomain", "cnameVerificationToken", "isCustomCertificate", "customCertificate", "customCertificateKey")
               VALUES (1, gen_random_uuid(), gen_random_uuid(), gen_random_uuid(), 'status', {}, 'token', {custom}, {}, {})"#,
            quoted(domain),
            value(certificate),
            value(key),
        ),
    )
    .await
}

fn cluster_key() -> Arc<ClusterKeyAuthorization> {
    Arc::new(ClusterKeyAuthorization::new(
        Some(CLUSTER.to_string()),
        "0".repeat(64),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    ))
}

fn lines(body: &str) -> TestResult<Vec<Value>> {
    body.lines()
        .map(|line| serde_json::from_str(line).map_err(Into::into))
        .collect()
}

fn etag_of(certificates: &[IngressCertificate]) -> String {
    let mut hash = Sha256::new();
    for c in certificates {
        hash.update(format!("{}\n", json!([c.domain, c.certificate, c.key])).as_bytes());
    }
    hex::encode(hash.finalize())
}

#[tokio::test]
async fn the_ingress_is_sent_every_certificate_it_serves() -> TestResult {
    crate::support::logged();
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let encrypted = |text: &str| ou_crypto::encrypt(text, SECRET);
    let primary = certificate("oneuptime.example.com");
    add_acme(
        &pool,
        "oneuptime.example.com",
        &primary.certificate,
        &encrypted(&primary.key),
        false,
    )
    .await?;
    add_acme(
        &pool,
        "__oneuptime_acme_account_key__",
        "x",
        &encrypted("account"),
        false,
    )
    .await?;
    add_acme(&pool, "gone.example.com", "x", &encrypted("x"), true).await?;
    let shop = certificate("shop.example.com");
    add_acme(&pool, "shop.example.com", "acme", &encrypted("acme"), false).await?;
    add_acme(&pool, "unreadable.example.com", "x", "U2FsdGVkX1", false).await?;
    add_acme(&pool, "empty.example.com", "", &encrypted("x"), false).await?;
    let plain = certificate("plain.example.com");
    add_acme(
        &pool,
        "plain.example.com",
        &plain.certificate,
        &plain.key,
        false,
    )
    .await?;

    let blog = certificate("blog.example.com");
    add_uploaded(
        &pool,
        "StatusPageDomain",
        "statusPageId",
        " Shop.Example.com ",
        Some("first"),
        Some(&encrypted("first")),
        true,
    )
    .await?;
    add_uploaded(
        &pool,
        "StatusPageDomain",
        "statusPageId",
        "blog.example.com",
        Some(&blog.certificate),
        Some(&encrypted(&blog.key)),
        true,
    )
    .await?;
    add_uploaded(
        &pool,
        "StatusPageDomain",
        "statusPageId",
        "   ",
        Some("x"),
        Some("x"),
        true,
    )
    .await?;
    add_uploaded(
        &pool,
        "StatusPageDomain",
        "statusPageId",
        "managed.example.com",
        Some("x"),
        Some("x"),
        false,
    )
    .await?;
    add_uploaded(
        &pool,
        "DashboardDomain",
        "dashboardId",
        "shop.example.com",
        Some(&shop.certificate),
        Some(&encrypted(&shop.key)),
        true,
    )
    .await?;
    add_uploaded(
        &pool,
        "FormDomain",
        "formId",
        "form.example.com",
        Some(""),
        Some(&encrypted("x")),
        true,
    )
    .await?;
    add_acme(&pool, "form.example.com", "x", &encrypted("x"), false).await?;

    let reader = CertificateReader::new(
        pool.clone(),
        " OneUptime.example.com:443 ",
        SECRET,
        Some(concat!("old-", "key").to_string()),
    );
    assert_eq!(
        reader.all(CertificateSet::PrimaryHost).await?,
        vec![primary.clone()]
    );
    let custom = reader.all(CertificateSet::CustomDomains).await?;
    let acme_domains: Vec<String> = custom[2..].iter().map(|c| c.domain.clone()).collect();
    assert_eq!(custom[..2].to_vec(), vec![blog.clone(), shop.clone()]);
    assert_eq!(acme_domains.len(), 2);
    assert!(acme_domains.contains(&"oneuptime.example.com".to_string()));
    assert!(acme_domains.contains(&"plain.example.com".to_string()));
    let etag = reader.etag_of(CertificateSet::CustomDomains).await?;
    assert_eq!(etag, etag_of(&custom));

    let routes: Router = router(reader.clone(), cluster_key());
    let wire = encode_cluster_key_header_value(CLUSTER)?;
    let keyed = [(CLUSTER_KEY_HEADER, wire.as_str())];
    let unkeyed = post_json(&routes, PATH, &json!({"set": "primary-host"}), &[]).await?;
    assert_eq!(unkeyed.status, 400);
    let unnamed = post_json(&routes, PATH, &json!({"set": "everything"}), &keyed).await?;
    assert_eq!(
        (unnamed.status.as_u16(), unnamed.json()?["message"].clone()),
        (
            400,
            json!("Name the set of certificates: primary-host or custom-domains.")
        )
    );
    let text = send(
        &routes,
        Request::post(PATH)
            .header(CLUSTER_KEY_HEADER, wire.as_str())
            .header("content-type", "text/plain")
            .body(Body::from("set=primary-host"))?,
    )
    .await?;
    assert_eq!(text.status, 400);
    let broken = send(
        &routes,
        Request::post(PATH)
            .header(CLUSTER_KEY_HEADER, wire.as_str())
            .header("content-type", "application/json")
            .body(Body::from("{"))?,
    )
    .await?;
    assert_eq!(broken.status, 400);

    let host = post_json(&routes, PATH, &json!({"set": "primary-host"}), &keyed).await?;
    assert_eq!(host.status, 200);
    assert_eq!(host.header("content-type"), NDJSON_CONTENT_TYPE);
    assert_eq!(host.header("cache-control"), "no-store");
    let host_lines = lines(&host.body)?;
    assert_eq!(host_lines[0], json!(primary));
    assert_eq!(
        host_lines[1],
        json!({"end": true, "etag": etag_of(&[primary]), "unchanged": false, "count": 1})
    );

    let unchanged = post_json(
        &routes,
        PATH,
        &json!({"set": "custom-domains", "etag": etag}),
        &keyed,
    )
    .await?;
    assert_eq!(
        lines(&unchanged.body)?,
        vec![json!({"end": true, "etag": etag, "unchanged": true, "count": 0})]
    );
    let changed = post_json(
        &routes,
        PATH,
        &json!({"set": "custom-domains", "etag": "stale"}),
        &keyed,
    )
    .await?;
    let changed_lines = lines(&changed.body)?;
    assert_eq!(changed_lines.len(), custom.len() + 1);
    assert_eq!(changed_lines[custom.len()]["etag"], json!(etag));

    // A Let's Encrypt row past the first batch is read too.
    sqlx::query(
        r#"INSERT INTO "AcmeCertificate" ("version", "domain", "certificate", "certificateKey", "issuedAt", "expiresAt")
           SELECT 1, 'batch-' || n || '.example.com', 'cert', 'key', now(), now() FROM generate_series(1, 501) AS n"#,
    )
    .execute(&pool)
    .await?;
    assert_eq!(
        reader.all(CertificateSet::CustomDomains).await?.len(),
        custom.len() + 501
    );

    // The Let's Encrypt rows going away part-way cuts the answer short.
    let response = tokio::time::timeout(
        LIMIT,
        routes.clone().oneshot(
            Request::post(PATH)
                .header(CLUSTER_KEY_HEADER, wire.as_str())
                .header("content-type", "application/json")
                .body(Body::from(json!({"set": "custom-domains"}).to_string()))?,
        ),
    )
    .await??;
    assert_eq!(response.status(), 200);
    sqlx::query(r#"ALTER TABLE "AcmeCertificate" RENAME TO "AcmeCertificateAway""#)
        .execute(&pool)
        .await?;
    let cut = tokio::time::timeout(LIMIT, response.into_body().collect()).await?;
    sqlx::query(r#"ALTER TABLE "AcmeCertificateAway" RENAME TO "AcmeCertificate""#)
        .execute(&pool)
        .await?;
    assert!(cut.is_err());
    Ok(())
}

#[tokio::test]
async fn a_database_that_does_not_answer_is_a_server_error() -> TestResult {
    crate::support::logged();
    let reader = CertificateReader::new(unreachable_pool()?, "oneuptime.example.com", SECRET, None);
    let routes = router(reader, cluster_key());
    let wire = encode_cluster_key_header_value(CLUSTER)?;
    let keyed = [(CLUSTER_KEY_HEADER, wire.as_str())];
    let custom = post_json(&routes, PATH, &json!({"set": "custom-domains"}), &keyed).await?;
    assert_eq!(
        (custom.status.as_u16(), custom.json()?["message"].clone()),
        (500, json!("Server Error"))
    );
    let with_etag = post_json(
        &routes,
        PATH,
        &json!({"set": "primary-host", "etag": "x"}),
        &keyed,
    )
    .await?;
    assert_eq!(with_etag.status, 500);
    let localhost = CertificateReader::new(unreachable_pool()?, "localhost", SECRET, None);
    assert_eq!(
        localhost.all(CertificateSet::PrimaryHost).await?,
        Vec::new()
    );
    Ok(())
}
