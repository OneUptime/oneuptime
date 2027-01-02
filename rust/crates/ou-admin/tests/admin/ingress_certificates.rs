//! THE INGRESS'S TLS CERTIFICATES, FROM THE APP (#12140): the route the
//! ingress's certificate fetch asks, over an installation's rows in
//! PostgreSQL, as `IngressCertificatesFromTheApp.test.ts` holds it.

use std::sync::Arc;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use http_body_util::BodyExt;
use ou_admin::answers::INVALID_JSON_BODY_MESSAGE;
use ou_admin::certificates::{
    AcmeCertificateRow, CertificateReadError, CertificateRows, CustomDomainKind, EncryptionSecrets,
    PgCertificateRows, UploadedCertificateRow,
};
use ou_admin::ingress_certificates::{
    is_valid_domain, primary_hostname, strip_port, ACME_CERTIFICATES_PER_BATCH,
    NAME_THE_SET_MESSAGE,
};
use ou_http_kit::cluster_key::{encode_cluster_key_header_value, CLUSTER_KEY_HEADER};
use ou_testkit::{or_skip, trace_everything};
use parking_lot::Mutex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use tower::ServiceExt;
use uuid::Uuid;

use crate::support::{cluster_key, manual_clock, read_whole, send, Logs, Parts, TestResult};

const PRIMARY_HOSTNAME: &str = "oneuptime.acme.com";

fn encryption_secret() -> String {
    format!("{}-{}", "encryption", Uuid::new_v4().simple())
}

fn uploaded_certificate(domain: &str, by: &str) -> String {
    format!("-----BEGIN CERTIFICATE-----\n{domain} uploaded by {by}\n-----END CERTIFICATE-----\n")
}

fn uploaded_key(domain: &str, by: &str) -> String {
    format!("-----BEGIN PRIVATE KEY-----\n{domain} uploaded by {by}\n-----END PRIVATE KEY-----\n")
}

fn lets_encrypt_certificate(domain: &str) -> String {
    format!("-----BEGIN CERTIFICATE-----\n{domain} from Let's Encrypt\n-----END CERTIFICATE-----\n")
}

fn lets_encrypt_key(domain: &str) -> String {
    format!("-----BEGIN EC PRIVATE KEY-----\n{domain} from Let's Encrypt\n-----END EC PRIVATE KEY-----\n")
}

/// The n-th certificate's id: the ids sort as the certificates are numbered.
fn id_of(index: usize) -> Result<Uuid, uuid::Error> {
    Uuid::parse_str(&format!("00000000-0000-4000-8000-{index:012}"))
}

/// A custom domain's row.
struct Row<'a> {
    kind: CustomDomainKind,
    full_domain: &'a str,
    certificate: Option<String>,
    stored_key: Option<String>,
    is_custom_certificate: bool,
    is_cname_verified: bool,
    deleted: bool,
}

impl<'a> Row<'a> {
    fn new(kind: CustomDomainKind, full_domain: &'a str) -> Self {
        Self {
            kind,
            full_domain,
            certificate: None,
            stored_key: None,
            is_custom_certificate: true,
            is_cname_verified: true,
            deleted: false,
        }
    }
}

/// An installation's tables, without the rows the custom domains' tables
/// point at: these tests read the domains alone.
struct Installation {
    pool: PgPool,
    secret: String,
}

impl Installation {
    async fn new(pool: PgPool) -> Result<Self, sqlx::Error> {
        sqlx::query(
            r#"DO $$ DECLARE r record; BEGIN
                 FOR r IN SELECT conrelid::regclass AS t, conname FROM pg_constraint
                   WHERE contype = 'f' AND conrelid IN ('"StatusPageDomain"'::regclass,
                     '"DashboardDomain"'::regclass, '"FormDomain"'::regclass)
                 LOOP EXECUTE format('ALTER TABLE %s DROP CONSTRAINT %I', r.t, r.conname); END LOOP;
               END $$"#,
        )
        .execute(&pool)
        .await?;
        Ok(Self {
            pool,
            secret: encryption_secret(),
        })
    }

    fn rows(&self) -> PgCertificateRows {
        PgCertificateRows::new(
            self.pool.clone(),
            EncryptionSecrets::new(self.secret.clone(), None),
        )
    }

    fn seal(&self, key: &str) -> String {
        ou_crypto::encrypt(key, &self.secret)
    }

    async fn custom_domain(&self, row: Row<'_>) -> Result<(), sqlx::Error> {
        let owner = match row.kind {
            CustomDomainKind::StatusPage => "statusPageId",
            CustomDomainKind::Dashboard => "dashboardId",
            CustomDomainKind::Form => "formId",
        };
        let sql = format!(
            "INSERT INTO \"{}\" (\"version\", \"projectId\", \"domainId\", \"{owner}\", \"subdomain\", \
             \"fullDomain\", \"cnameVerificationToken\", \"isCnameVerified\", \"isCustomCertificate\", \
             \"customCertificate\", \"customCertificateKey\", \"createdAt\", \"deletedAt\") \
             VALUES (1, $1, $2, $3, 'status', $4, 'token', $5, $6, $7, $8, clock_timestamp(), \
             CASE WHEN $9 THEN now() END)",
            row.kind.table()
        );
        sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(Uuid::new_v4())
            .bind(row.full_domain)
            .bind(row.is_cname_verified)
            .bind(row.is_custom_certificate)
            .bind(row.certificate)
            .bind(row.stored_key)
            .bind(row.deleted)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    async fn uploaded(
        &self,
        kind: CustomDomainKind,
        domain: &str,
        by: &str,
    ) -> Result<(), sqlx::Error> {
        let name = domain.trim().to_lowercase();
        self.custom_domain(Row {
            certificate: Some(uploaded_certificate(&name, by)),
            stored_key: Some(self.seal(&uploaded_key(&name, by))),
            ..Row::new(kind, domain)
        })
        .await
    }

    async fn lets_encrypt(
        &self,
        domain: &str,
        index: usize,
        stored_key: Option<String>,
    ) -> TestResult {
        let name = domain.to_lowercase();
        let stored_key = stored_key.unwrap_or_else(|| self.seal(&lets_encrypt_key(&name)));
        sqlx::query(
            "INSERT INTO \"AcmeCertificate\" (\"_id\", \"version\", \"domain\", \"certificate\", \
             \"certificateKey\", \"issuedAt\", \"expiresAt\") VALUES ($1, 1, $2, $3, $4, now(), now())",
        )
        .bind(id_of(index)?)
        .bind(domain)
        .bind(lets_encrypt_certificate(&name))
        .bind(stored_key)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Uploaded certificates on each kind of custom domain (one name on two
    /// kinds, and one written as an operator might), Let's Encrypt ones (one
    /// for a name with an uploaded certificate, one whose key no longer
    /// decrypts, and the ACME account's own record), and the primary host's.
    async fn fill(&self) -> TestResult {
        use CustomDomainKind::{Dashboard, Form, StatusPage};
        self.uploaded(StatusPage, "status.acme.com", "a status page")
            .await?;
        self.uploaded(StatusPage, " Shared.Acme.com ", "a status page")
            .await?;
        self.uploaded(Dashboard, "shared.acme.com", "a dashboard")
            .await?;
        self.uploaded(Dashboard, "dash.acme.com", "a dashboard")
            .await?;
        self.uploaded(Form, "form.acme.com", "a form").await?;
        self.lets_encrypt_installation().await
    }

    async fn lets_encrypt_installation(&self) -> TestResult {
        self.lets_encrypt(PRIMARY_HOSTNAME, 0, None).await?;
        self.lets_encrypt("status.acme.com", 1, None).await?;
        self.lets_encrypt("le.acme.com", 2, None).await?;
        self.lets_encrypt("Mixed.Acme.com", 3, None).await?;
        self.lets_encrypt("undecryptable.acme.com", 4, Some(String::new()))
            .await?;
        self.lets_encrypt("__oneuptime_acme_account_key__", 5, None)
            .await?;
        self.lets_encrypt("le2.acme.com", 6, None).await
    }
}

/// What a test makes the reads do, and what they were asked.
#[derive(Debug, Default)]
struct Control {
    uploads: usize,
    acme_batches: Vec<i64>,
    primary_host_reads: usize,
    failing_kind: Option<CustomDomainKind>,
    failing_acme_batch: Option<usize>,
}

/// The installation's rows, with reads counted and failed on demand.
#[derive(Debug)]
struct Recorded {
    rows: PgCertificateRows,
    control: Arc<Mutex<Control>>,
}

fn lost_connection() -> CertificateReadError {
    CertificateReadError::Database(sqlx::Error::Protocol(
        "connection terminated unexpectedly".to_string(),
    ))
}

#[async_trait]
impl CertificateRows for Recorded {
    async fn uploaded_certificates(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError> {
        let failing = {
            let mut control = self.control.lock();
            control.uploads += 1;
            control.failing_kind == Some(kind)
        };
        if failing {
            return Err(lost_connection());
        }
        self.rows.uploaded_certificates(kind).await
    }

    async fn uploaded_certificate_domains(
        &self,
        kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError> {
        self.rows.uploaded_certificate_domains(kind).await
    }

    async fn acme_certificates_after(
        &self,
        after: Option<Uuid>,
        limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
        let failing = {
            let mut control = self.control.lock();
            control.acme_batches.push(limit);
            control.failing_acme_batch == Some(control.acme_batches.len())
        };
        if failing {
            return Err(lost_connection());
        }
        self.rows.acme_certificates_after(after, limit).await
    }

    async fn acme_certificate_of(
        &self,
        domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError> {
        self.control.lock().primary_host_reads += 1;
        self.rows.acme_certificate_of(domain).await
    }
}

struct Route {
    router: axum::Router,
    control: Arc<Mutex<Control>>,
}

fn route(installation: &Installation) -> Route {
    let control = Arc::new(Mutex::new(Control::default()));
    let (_, clock) = manual_clock();
    let mut parts = Parts::new(clock);
    parts.rows = Arc::new(Recorded {
        rows: installation.rows(),
        control: Arc::clone(&control),
    });
    Route {
        router: parts.router(),
        control,
    }
}

fn ask(body: &Value) -> Result<Request<Body>, axum::http::Error> {
    ask_with_key(
        body,
        Some(&encode_cluster_key_header_value(&cluster_key()).unwrap_or_default()),
    )
}

fn ask_with_key(body: &Value, key: Option<&str>) -> Result<Request<Body>, axum::http::Error> {
    let mut request =
        Request::post("/api/ingress/certificates").header("content-type", "application/json");
    if let Some(key) = key {
        request = request.header(CLUSTER_KEY_HEADER, key);
    }
    request.body(Body::from(body.to_string()))
}

fn lines_of(body: &str) -> Result<Vec<Value>, serde_json::Error> {
    body.lines().map(serde_json::from_str).collect()
}

/// The ETag of the lines a set's answer carries.
fn etag_of(lines: &[Value]) -> String {
    let mut hash = Sha256::new();
    for line in lines.iter().filter(|line| line.get("domain").is_some()) {
        let values = json!([line["domain"], line["certificate"], line["key"]]);
        hash.update(format!("{values}\n"));
    }
    hex::encode(hash.finalize())
}

fn certificate_line(domain: &str, certificate: String, key: String) -> Value {
    json!({ "domain": domain, "certificate": certificate, "key": key })
}

#[tokio::test]
async fn the_custom_domains_certificates_one_a_line_uploaded_first_and_the_last_kind_wins(
) -> TestResult {
    let logs = Logs::capture();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation.fill().await?;

    let answer = send(
        &route(&installation).router,
        ask(&json!({ "set": "custom-domains", "etag": "" }))?,
    )
    .await?;

    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("application/x-ndjson; charset=utf-8")
    );
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    let lines = lines_of(&answer.body)?;
    let le = |domain: &str| {
        certificate_line(
            domain,
            lets_encrypt_certificate(domain),
            lets_encrypt_key(domain),
        )
    };
    let up = |domain: &str, by: &str| {
        certificate_line(
            domain,
            uploaded_certificate(domain, by),
            uploaded_key(domain, by),
        )
    };
    assert_eq!(
        lines[..8],
        [
            // shared.acme.com once: the dashboard's, where the status page's was.
            up("shared.acme.com", "a dashboard"),
            up("status.acme.com", "a status page"),
            up("dash.acme.com", "a dashboard"),
            up("form.acme.com", "a form"),
            le(PRIMARY_HOSTNAME),
            le("le.acme.com"),
            le("mixed.acme.com"),
            le("le2.acme.com"),
        ]
    );
    assert_eq!(
        lines[8],
        json!({ "end": true, "etag": etag_of(&lines), "unchanged": false, "count": 8 })
    );
    assert_eq!(lines.len(), 9);
    // The line is the one JSON.stringify writes: its keys in their order.
    assert!(answer
        .body
        .starts_with("{\"domain\":\"shared.acme.com\",\"certificate\":"));
    assert!(answer.body.ends_with("\"count\":8}\n"));
    assert_eq!(
        logs.count("Not sending the Let's Encrypt certificate of undecryptable.acme.com to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."),
        1
    );
    Ok(())
}

#[tokio::test]
async fn an_uploaded_certificate_without_its_key_is_not_sent_and_a_deleted_or_switched_off_one_is_not_read(
) -> TestResult {
    let logs = Logs::capture();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    let certificate = Some(uploaded_certificate("kept.acme.com", "a form"));
    let key = Some(installation.seal(&uploaded_key("kept.acme.com", "a form")));
    let form = CustomDomainKind::Form;
    let uploaded = |full_domain| Row {
        certificate: certificate.clone(),
        stored_key: key.clone(),
        ..Row::new(form, full_domain)
    };
    // The CNAME is not what an uploaded certificate waits for.
    installation
        .custom_domain(Row {
            is_cname_verified: false,
            ..uploaded("kept.acme.com")
        })
        .await?;
    installation
        .custom_domain(Row {
            stored_key: Some(String::new()),
            ..uploaded("keyless.acme.com")
        })
        .await?;
    installation
        .custom_domain(Row {
            deleted: true,
            ..uploaded("deleted.acme.com")
        })
        .await?;
    installation
        .custom_domain(Row {
            is_custom_certificate: false,
            ..uploaded("off.acme.com")
        })
        .await?;
    installation
        .custom_domain(Row::new(form, "nothing.acme.com"))
        .await?;
    installation.custom_domain(uploaded("   ")).await?;
    // Its Let's Encrypt certificate is not sent either: the uploaded one is the domain's.
    installation
        .lets_encrypt("keyless.acme.com", 1, None)
        .await?;

    let answer = send(
        &route(&installation).router,
        ask(&json!({ "set": "custom-domains" }))?,
    )
    .await?;

    let lines = lines_of(&answer.body)?;
    assert_eq!(lines.len(), 2);
    assert_eq!(lines[0]["domain"], "kept.acme.com");
    assert_eq!(lines[0]["key"], uploaded_key("kept.acme.com", "a form"));
    assert_eq!(
        logs.count("Not sending the uploaded certificate of the form domain keyless.acme.com to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."),
        1
    );
    assert_eq!(
        installation
            .rows()
            .uploaded_certificate_domains(form)
            .await?,
        // Newest first.
        [
            Some("   ".to_string()),
            Some("keyless.acme.com".to_string()),
            Some("kept.acme.com".to_string())
        ]
    );
    assert!(format!("{:?}", installation.rows()).starts_with("PgCertificateRows"));
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_certificate_is_hosts_without_its_port() -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation.fill().await?;
    let route = route(&installation);

    let answer = send(
        &route.router,
        ask(&json!({ "set": "primary-host", "etag": "" }))?,
    )
    .await?;

    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("application/x-ndjson; charset=utf-8")
    );
    assert_eq!(answer.header("cache-control"), Some("no-store"));
    let lines = lines_of(&answer.body)?;
    assert_eq!(
        lines,
        [
            certificate_line(
                PRIMARY_HOSTNAME,
                lets_encrypt_certificate(PRIMARY_HOSTNAME),
                lets_encrypt_key(PRIMARY_HOSTNAME)
            ),
            json!({ "end": true, "etag": etag_of(&lines), "unchanged": false, "count": 1 }),
        ]
    );
    // Neither the custom domains' tables nor the Let's Encrypt batches are read.
    assert_eq!(route.control.lock().uploads, 0);
    assert!(route.control.lock().acme_batches.is_empty());
    Ok(())
}

#[tokio::test]
async fn the_primary_hosts_certificate_not_issued_yet_is_the_last_line_alone() -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation.lets_encrypt("le.acme.com", 2, None).await?;
    let route = route(&installation);

    let answer = send(&route.router, ask(&json!({ "set": "primary-host" }))?).await?;

    assert_eq!(answer.status, 200);
    assert_eq!(
        answer.header("content-type"),
        Some("application/x-ndjson; charset=utf-8")
    );
    let empty = hex::encode(Sha256::digest(b""));
    assert_eq!(
        lines_of(&answer.body)?,
        [json!({ "end": true, "etag": empty, "unchanged": false, "count": 0 })]
    );
    assert_eq!(route.control.lock().primary_host_reads, 1);
    Ok(())
}

#[tokio::test]
async fn a_host_that_names_no_domain_has_no_certificate_and_nothing_is_read() -> TestResult {
    trace_everything();
    for host in [
        "",
        "localhost:3000",
        "10.0.0.1",
        "[::1]:443",
        "__oneuptime_x.com",
        "a..com",
    ] {
        assert_eq!(primary_hostname(host), None, "{host}");
    }
    assert_eq!(
        primary_hostname(" OneUptime.Acme.com:8443 ").as_deref(),
        Some(PRIMARY_HOSTNAME)
    );
    assert_eq!(strip_port("[2001:db8::1]:443"), "[2001:db8::1]");
    assert_eq!(strip_port("2001:db8::1"), "2001:db8::1");
    assert_eq!(strip_port("acme.com:443"), "acme.com");
    assert!(is_valid_domain("a-1.Acme.COM"));
    for name in [
        "acme", "acme.c", "acme.c0m", "-a.com", "a-.com", "a_b.com", ".com", "",
    ] {
        assert!(!is_valid_domain(name), "{name}");
    }
    assert!(!is_valid_domain(&format!("{}.com", "a".repeat(64))));
    assert!(!is_valid_domain(&format!("{}com", "a.".repeat(127))));
    assert!(!is_valid_domain(&format!("a.{}", "c".repeat(64))));

    // A read would fail the answer: there is none.
    let (_, clock) = manual_clock();
    let mut parts = Parts::new(clock);
    parts.host = "localhost:3002".to_string();
    parts.rows = Arc::new(Unreadable);
    let answer = send(&parts.router(), ask(&json!({ "set": "primary-host" }))?).await?;
    assert_eq!(answer.status, 200);
    assert_eq!(lines_of(&answer.body)?.len(), 1);
    Ok(())
}

/// Rows no read gets to.
#[derive(Debug)]
struct Unreadable;

#[async_trait]
impl CertificateRows for Unreadable {
    async fn uploaded_certificates(
        &self,
        _kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError> {
        Err(lost_connection())
    }

    async fn uploaded_certificate_domains(
        &self,
        _kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError> {
        Err(lost_connection())
    }

    async fn acme_certificates_after(
        &self,
        _after: Option<Uuid>,
        _limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
        Err(lost_connection())
    }

    async fn acme_certificate_of(
        &self,
        _domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError> {
        Err(lost_connection())
    }
}

#[tokio::test]
async fn asked_again_with_the_sets_etag_the_last_line_alone_and_after_a_renewal_every_line_again(
) -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool.clone()).await?;
    installation.fill().await?;
    let route = route(&installation);

    let first = lines_of(
        &send(
            &route.router,
            ask(&json!({ "set": "custom-domains", "etag": "" }))?,
        )
        .await?
        .body,
    )?;
    let etag = first[8]["etag"].as_str().unwrap_or_default().to_string();
    assert_eq!(etag.len(), 64);
    assert!(etag
        .bytes()
        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase()));

    let again = send(
        &route.router,
        ask(&json!({ "set": "custom-domains", "etag": etag }))?,
    )
    .await?;
    assert_eq!(again.status, 200);
    assert_eq!(
        again.header("content-type"),
        Some("application/x-ndjson; charset=utf-8")
    );
    assert_eq!(again.header("cache-control"), Some("no-store"));
    assert_eq!(
        again.body,
        format!("{{\"end\":true,\"etag\":\"{etag}\",\"unchanged\":true,\"count\":0}}\n")
    );

    // le.acme.com renewed.
    let renewed = "-----BEGIN CERTIFICATE-----\nle.acme.com renewed\n-----END CERTIFICATE-----\n";
    sqlx::query(
        "UPDATE \"AcmeCertificate\" SET \"certificate\" = $1 WHERE \"domain\" = 'le.acme.com'",
    )
    .bind(renewed)
    .execute(&pool)
    .await?;
    let after = lines_of(
        &send(
            &route.router,
            ask(&json!({ "set": "custom-domains", "etag": etag }))?,
        )
        .await?
        .body,
    )?;
    assert_eq!(after.len(), 9);
    assert_eq!(after[5]["certificate"], renewed);
    assert_eq!(after[8]["unchanged"], false);
    assert_ne!(after[8]["etag"], json!(etag));
    assert_eq!(after[8]["etag"], json!(etag_of(&after)));
    Ok(())
}

#[tokio::test]
async fn the_lets_encrypt_certificates_are_read_a_batch_at_a_time_and_every_one_is_sent(
) -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool.clone()).await?;
    use CustomDomainKind::{Dashboard, Form, StatusPage};
    installation
        .uploaded(StatusPage, "status.acme.com", "a status page")
        .await?;
    installation
        .uploaded(StatusPage, " Shared.Acme.com ", "a status page")
        .await?;
    installation
        .uploaded(Dashboard, "shared.acme.com", "a dashboard")
        .await?;
    installation
        .uploaded(Dashboard, "dash.acme.com", "a dashboard")
        .await?;
    installation
        .uploaded(Form, "form.acme.com", "a form")
        .await?;
    let count = usize::try_from(ACME_CERTIFICATES_PER_BATCH * 2 + 3)?;
    let mut ids = Vec::new();
    let mut domains = Vec::new();
    let mut certificates = Vec::new();
    let mut keys = Vec::new();
    for index in 0..count {
        let domain = format!("site-{index}.acme.com");
        ids.push(id_of(index)?);
        certificates.push(lets_encrypt_certificate(&domain));
        keys.push(installation.seal(&lets_encrypt_key(&domain)));
        domains.push(domain);
    }
    sqlx::query(
        "INSERT INTO \"AcmeCertificate\" (\"_id\", \"version\", \"domain\", \"certificate\", \"certificateKey\", \
         \"issuedAt\", \"expiresAt\") SELECT id, 1, domain, certificate, key, now(), now() \
         FROM UNNEST($1::uuid[], $2::text[], $3::text[], $4::text[]) AS t(id, domain, certificate, key)",
    )
    .bind(&ids)
    .bind(&domains)
    .bind(&certificates)
    .bind(&keys)
    .execute(&pool)
    .await?;
    let route = route(&installation);

    let lines = lines_of(
        &send(&route.router, ask(&json!({ "set": "custom-domains" }))?)
            .await?
            .body,
    )?;

    // The four uploaded names, and every Let's Encrypt one.
    assert_eq!(lines.len(), 4 + count + 1);
    assert_eq!(lines[4 + count]["count"], json!(4 + count));
    assert_eq!(lines[4]["domain"], "site-0.acme.com");
    assert_eq!(
        lines[3 + count]["domain"],
        format!("site-{}.acme.com", count - 1)
    );
    assert_eq!(ACME_CERTIFICATES_PER_BATCH, 500);
    let batches = route.control.lock().acme_batches.clone();
    assert_eq!(batches, [500, 500, 500]);
    Ok(())
}

#[tokio::test]
async fn a_read_that_fails_before_the_first_line_is_an_error_answer_and_one_after_it_ends_the_answer_early(
) -> TestResult {
    let logs = Logs::capture();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation.fill().await?;
    let route = route(&installation);

    route.control.lock().failing_kind = Some(CustomDomainKind::StatusPage);
    let failed = send(
        &route.router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/json")
            .header("x-request-id", "4f1c2a9e-0000-4000-8000-000000000000")
            .header(
                CLUSTER_KEY_HEADER,
                encode_cluster_key_header_value(&cluster_key()).unwrap_or_default(),
            )
            .body(Body::from(json!({ "set": "custom-domains" }).to_string()))?,
    )
    .await?;
    assert_eq!(failed.status, 500);
    assert_eq!(
        failed.json()?,
        json!({
            "error": "The server ran into a problem it could not explain, so this did not finish. Try again, and if it keeps failing, give this reference to your administrator or OneUptime support: 4f1c2a9e.",
            "reference": "4f1c2a9e"
        })
    );
    assert_eq!(logs.count("connection terminated unexpectedly"), 1);

    // With an ETag, the set is read for it first: the same answer.
    let stale = send(
        &route.router,
        ask(&json!({ "set": "custom-domains", "etag": "0".repeat(64) }))?,
    )
    .await?;
    assert_eq!(stale.status, 500);
    assert_eq!(stale.json()?["reference"].as_str().map(str::len), Some(8));

    route.control.lock().failing_kind = None;
    route.control.lock().failing_acme_batch = Some(1);
    let response = route
        .router
        .clone()
        .oneshot(ask(&json!({ "set": "custom-domains" }))?)
        .await?;
    assert_eq!(response.status(), 200);
    assert!(read_whole(response).await.is_err());
    assert_eq!(
        logs.count(
            "Stopped sending the custom-domains certificates to the ingress after 4 of them."
        ),
        1
    );
    Ok(())
}

/// A key that cannot be decrypted costs its own domain its certificate, and no other one's. The
/// primary host's certificate is read alone, and that read fails.
#[tokio::test]
async fn a_key_that_cannot_be_decrypted_costs_only_its_own_domain() -> TestResult {
    let logs = Logs::capture();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    let malformed = format!("{}\u{1}", ou_crypto::ENCRYPTED_VALUE_PREFIX);
    installation
        .lets_encrypt(PRIMARY_HOSTNAME, 0, Some(malformed.clone()))
        .await?;
    installation.lets_encrypt("le.acme.com", 1, None).await?;
    installation
        .custom_domain(Row {
            certificate: Some("certificate".into()),
            stored_key: Some(malformed),
            ..Row::new(CustomDomainKind::Dashboard, "dash.acme.com")
        })
        .await?;
    installation
        .uploaded(CustomDomainKind::Dashboard, "kept.acme.com", "a dashboard")
        .await?;
    let route = route(&installation);

    let answer = send(&route.router, ask(&json!({ "set": "custom-domains" }))?).await?;
    assert_eq!(answer.status, 200);
    let lines = lines_of(&answer.body)?;
    assert_eq!(
        lines[..2],
        [
            certificate_line(
                "kept.acme.com",
                uploaded_certificate("kept.acme.com", "a dashboard"),
                uploaded_key("kept.acme.com", "a dashboard"),
            ),
            certificate_line(
                "le.acme.com",
                lets_encrypt_certificate("le.acme.com"),
                lets_encrypt_key("le.acme.com"),
            ),
        ]
    );
    assert_eq!(lines.len(), 3);
    for certificate in [
        "uploaded certificate of the dashboard domain dash.acme.com",
        "Let's Encrypt certificate of oneuptime.acme.com",
    ] {
        let said = format!(
            "Not sending the {certificate} to the ingress: its certificate or private key could not be read. Check that ENCRYPTION_SECRET is the one it was stored with."
        );
        assert_eq!(logs.count(&said), 1, "{said}");
    }

    let answer = send(&route.router, ask(&json!({ "set": "primary-host" }))?).await?;
    assert_eq!(answer.status, 500);
    assert_eq!(logs.count("Malformed UTF-8 data"), 1);
    Ok(())
}

#[tokio::test]
async fn an_ingress_that_goes_away_stops_the_reads() -> TestResult {
    let logs = Logs::capture();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool.clone()).await?;
    let count = 200;
    let mut ids = Vec::new();
    let mut domains = Vec::new();
    for index in 0..count {
        ids.push(id_of(index)?);
        domains.push(format!("site-{index}.acme.com"));
    }
    let key =
        installation.seal("-----BEGIN EC PRIVATE KEY-----\nk\n-----END EC PRIVATE KEY-----\n");
    sqlx::query(
        "INSERT INTO \"AcmeCertificate\" (\"_id\", \"version\", \"domain\", \"certificate\", \"certificateKey\", \
         \"issuedAt\", \"expiresAt\") SELECT id, 1, domain, 'certificate', $3, now(), now() \
         FROM UNNEST($1::uuid[], $2::text[]) AS t(id, domain)",
    )
    .bind(&ids)
    .bind(&domains)
    .bind(&key)
    .execute(&pool)
    .await?;
    let route = route(&installation);

    let response = route
        .router
        .clone()
        .oneshot(ask(&json!({ "set": "custom-domains" }))?)
        .await?;
    let mut body = response.into_body();
    let first = tokio::time::timeout(std::time::Duration::from_secs(30), body.frame()).await?;
    assert!(first.is_some());
    drop(body);

    assert!(logs.wait_for("The ingress closed the connection.").await);
    assert_eq!(
        logs.count("Stopped sending the custom-domains certificates to the ingress after"),
        1
    );
    Ok(())
}

#[tokio::test]
async fn the_route_reads_nothing_for_a_caller_without_the_installations_key() -> TestResult {
    trace_everything();
    let (_db, pool) = or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let installation = Installation::new(pool).await?;
    installation.fill().await?;
    let route = route(&installation);
    let body = json!({ "set": "custom-domains", "etag": "" });

    let other = encode_cluster_key_header_value("another installation's key").unwrap_or_default();
    let not_found = format!(
        "Cluster key not found. OneUptime's services send it in the \"{CLUSTER_KEY_HEADER}\" request header."
    );
    for (key, refusal) in [
        (None, not_found.as_str()),
        (Some(other.as_str()), "Invalid cluster key provided"),
        (
            Some("please-change-this-to-random-value"),
            "This cluster key is a value the OneUptime repository ships",
        ),
    ] {
        let answer = send(&route.router, ask_with_key(&body, key)?).await?;
        assert_eq!(answer.status, 400, "{key:?}");
        let message = answer.json()?["message"]
            .as_str()
            .unwrap_or_default()
            .to_string();
        assert!(message.starts_with(refusal), "{message}");
    }

    let control = route.control.lock();
    assert_eq!((control.uploads, control.acme_batches.len()), (0, 0));
    Ok(())
}

#[tokio::test]
async fn a_set_it_does_not_know_is_refused_in_error() -> TestResult {
    trace_everything();
    let (_, clock) = manual_clock();
    let router = Parts::new(clock).router();

    for body in [
        json!({}),
        json!({ "set": "everything" }),
        json!({ "set": ["primary-host"] }),
        json!(["primary-host"]),
    ] {
        let answer = send(&router, ask(&body)?).await?;
        assert_eq!(answer.status, 400, "{body}");
        assert_eq!(
            answer.json()?,
            json!({ "error": NAME_THE_SET_MESSAGE }),
            "{body}"
        );
    }

    let key = encode_cluster_key_header_value(&cluster_key()).unwrap_or_default();
    let not_json = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/json; charset=utf-8")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("{\"set\":"))?,
    )
    .await?;
    assert_eq!(
        (not_json.status, not_json.json()?),
        (400, json!({ "error": INVALID_JSON_BODY_MESSAGE }))
    );

    let scalar = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/json")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("\"primary-host\""))?,
    )
    .await?;
    assert_eq!(scalar.status, 400);

    // Not JSON at all: an empty body, as Express leaves it.
    for (content_type, body) in [
        ("text/plain", "{\"set\":\"primary-host\"}"),
        ("application/json", "\u{feff}"),
    ] {
        let answer = send(
            &router,
            Request::post("/api/ingress/certificates")
                .header("content-type", content_type)
                .header(CLUSTER_KEY_HEADER, key.as_str())
                .body(Body::from(body))?,
        )
        .await?;
        assert_eq!(
            answer.json()?,
            json!({ "error": NAME_THE_SET_MESSAGE }),
            "{content_type}"
        );
    }
    // A form names the set as JSON does.
    let form = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/x-www-form-urlencoded")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("set=primary-host&etag=a&etag=b&etag=c"))?,
    )
    .await?;
    assert_eq!(form.status, 200);
    let scim = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header("content-type", "application/scim+json")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("{\"set\":\"primary-host\"}"))?,
    )
    .await?;
    assert_eq!(scim.status, 200);
    let no_type = send(
        &router,
        Request::post("/api/ingress/certificates")
            .header(CLUSTER_KEY_HEADER, key.as_str())
            .body(Body::from("{\"set\":\"primary-host\"}"))?,
    )
    .await?;
    assert_eq!(no_type.status, 400);
    Ok(())
}
