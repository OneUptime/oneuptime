//! What the route tests share: the app's router over stand-ins, requests,
//! and the log lines a test reads.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::{Request, Response};
use axum::Router;
use http_body_util::BodyExt;
use ou_admin::certificates::{
    AcmeCertificateRow, CertificateReadError, CertificateRows, CustomDomainKind,
    UploadedCertificateRow,
};
use ou_admin::clock::Clock;
use ou_admin::custom_domain_allowed::CustomDomainLookup;
use ou_admin::status_health::InstallationHealthFindings;
use ou_admin::{build_admin_router, AdminServices, AdminState};
use ou_security::{
    ClientIpResolver, ClusterKeyAuthorization, InMemoryRateLimitStore, ManualClock, RateLimitStore,
    WrongClusterKeyLimit,
};
use parking_lot::Mutex;
use tower::ServiceExt;
use uuid::Uuid;

pub type TestResult = Result<(), Box<dyn std::error::Error + Send + Sync>>;

/// The installation's ONEUPTIME_SECRET, which the app and the ingress share,
/// as the Node suite writes it.
pub fn cluster_key() -> String {
    concat!("3b9f1c7e5a2d48f6", "-Ab+c/d=e@f&g%h").to_string()
}

/// A clock a test sets, a long way past the epoch, as Node's tests start theirs.
pub fn manual_clock() -> (Arc<ManualClock>, Clock) {
    let manual = Arc::new(ManualClock::new(1_700_000_000_000));
    let clock: Clock = manual.clone();
    (manual, clock)
}

/// The cluster key gate the app builds from ONEUPTIME_SECRET.
pub fn cluster_key_gate() -> Arc<ClusterKeyAuthorization> {
    Arc::new(ClusterKeyAuthorization::new(
        Some(cluster_key()),
        Uuid::new_v4().simple().to_string(),
        Arc::new(WrongClusterKeyLimit::new(Arc::new(
            InMemoryRateLimitStore::new(),
        ))),
        ClientIpResolver::default(),
    ))
}

/// Inserts a live master-admin row in PostgreSQL `"User"` so `master_admin_auth` live
/// verification passes for tests with a real pool.
pub async fn seed_master_admin(pool: &sqlx::PgPool) -> Result<Uuid, sqlx::Error> {
    let id = Uuid::new_v4();
    let slug = format!("master-{}", id.simple());
    let email = format!("{slug}@example.com");
    sqlx::query(
        r#"
        INSERT INTO "User" ("_id", "createdAt", "updatedAt", "version", "email", "slug", "isMasterAdmin")
        VALUES ($1, NOW(), NOW(), 1, $2, $3, true)
        "#,
    )
    .bind(id)
    .bind(email)
    .bind(slug)
    .execute(pool)
    .await?;
    Ok(id)
}

/// No certificates, and no question asked of them.
#[derive(Debug, Default)]
pub struct NoRows;

#[async_trait]
impl CertificateRows for NoRows {
    async fn uploaded_certificates(
        &self,
        _kind: CustomDomainKind,
    ) -> Result<Vec<UploadedCertificateRow>, CertificateReadError> {
        Ok(Vec::new())
    }

    async fn uploaded_certificate_domains(
        &self,
        _kind: CustomDomainKind,
    ) -> Result<Vec<Option<String>>, CertificateReadError> {
        Ok(Vec::new())
    }

    async fn acme_certificates_after(
        &self,
        _after: Option<Uuid>,
        _limit: i64,
    ) -> Result<Vec<AcmeCertificateRow>, CertificateReadError> {
        Ok(Vec::new())
    }

    async fn acme_certificate_of(
        &self,
        _domain: &str,
    ) -> Result<Option<AcmeCertificateRow>, CertificateReadError> {
        Ok(None)
    }
}

/// Verified custom domains, and every name asked about.
#[derive(Debug, Default)]
pub struct StandInDomains {
    pub verified: Mutex<Vec<String>>,
    pub asked: Mutex<Vec<String>>,
    pub failing: Mutex<bool>,
}

#[async_trait]
impl CustomDomainLookup for StandInDomains {
    async fn is_verified_custom_domain(&self, domain: &str) -> Result<bool, String> {
        self.asked.lock().push(domain.to_string());
        if *self.failing.lock() {
            return Err("PostgreSQL does not answer".to_string());
        }
        Ok(self.verified.lock().iter().any(|name| name == domain))
    }
}

/// The parts a router is built from, each a stand-in unless a test gives its own.
pub struct Parts {
    pub rows: Arc<dyn CertificateRows>,
    pub lookup: Arc<dyn CustomDomainLookup>,
    pub host: String,
    pub rate_limit_store: Option<Arc<dyn RateLimitStore>>,
    pub installation_health: Option<Arc<dyn InstallationHealthFindings>>,
    pub clock: Clock,
}

impl Parts {
    pub fn new(clock: Clock) -> Self {
        Self {
            rows: Arc::new(NoRows),
            lookup: Arc::new(StandInDomains::default()),
            host: "OneUptime.Acme.com:8443".to_string(),
            rate_limit_store: None,
            installation_health: None,
            clock,
        }
    }

    pub fn router(self) -> Router {
        build_admin_router(AdminState::from_parts(
            self.rows,
            self.lookup,
            &self.host,
            AdminServices {
                cluster_key: cluster_key_gate(),
                rate_limit_store: self.rate_limit_store,
                client_ip: ClientIpResolver::default(),
                installation_health: self.installation_health,
            },
            self.clock,
        ))
    }
}

/// A request's answer, its body read whole.
pub struct Answer {
    pub status: u16,
    pub headers: axum::http::HeaderMap,
    pub body: String,
}

impl Answer {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.get(name).and_then(|value| value.to_str().ok())
    }

    pub fn json(&self) -> Result<serde_json::Value, serde_json::Error> {
        serde_json::from_str(&self.body)
    }
}

/// Sends `request` to `router`, and reads the answer whole.
pub async fn send(
    router: &Router,
    request: Request<Body>,
) -> Result<Answer, Box<dyn std::error::Error + Send + Sync>> {
    let response =
        tokio::time::timeout(Duration::from_secs(30), router.clone().oneshot(request)).await??;
    read_whole(response).await
}

/// An answer read whole: an error when it ends before its end.
pub async fn read_whole(
    response: Response<Body>,
) -> Result<Answer, Box<dyn std::error::Error + Send + Sync>> {
    let status = response.status().as_u16();
    let headers = response.headers().clone();
    let bytes = tokio::time::timeout(Duration::from_secs(30), response.into_body().collect())
        .await??
        .to_bytes();
    Ok(Answer {
        status,
        headers,
        body: String::from_utf8(bytes.to_vec())?,
    })
}

/// Every line logged in this test's process (nextest runs each test in a
/// process of its own), through the `log` crate as `trace_everything` has
/// them written: the path coverage counts a multi-line event by.
static LOGGED: Mutex<Vec<String>> = Mutex::new(Vec::new());

struct CaptureLogger;

impl log::Log for CaptureLogger {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = format!("{} {}", record.level(), record.args());
        eprintln!("{line}");
        LOGGED.lock().push(line);
    }

    fn flush(&self) {}
}

static CAPTURE_LOGGER: CaptureLogger = CaptureLogger;

/// The log lines a test reads.
#[derive(Debug, Clone, Copy)]
pub struct Logs;

impl Logs {
    /// Every line from now on. In place of `trace_everything`: a process has
    /// one logger.
    pub fn capture() -> Self {
        let _ = log::set_logger(&CAPTURE_LOGGER);
        log::set_max_level(log::LevelFilter::Trace);
        Self
    }

    /// The lines written so far.
    pub fn lines(&self) -> Vec<String> {
        LOGGED.lock().clone()
    }

    /// How many lines hold `text`.
    pub fn count(&self, text: &str) -> usize {
        self.lines()
            .iter()
            .filter(|line| line.contains(text))
            .count()
    }

    /// Waits, a few seconds at most, for a line holding `text`.
    pub async fn wait_for(&self, text: &str) -> bool {
        for _ in 0..200 {
            if self.count(text) > 0 {
                return true;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        false
    }
}
