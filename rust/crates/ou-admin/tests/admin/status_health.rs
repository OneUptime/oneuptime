//! What `/status/health` says (#12838), as `StatusHealthRoute.test.ts` holds it.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::enterprise_license::{EnterpriseLicenseFacts, LicenseSource};
use ou_admin::health_findings::HealthThresholds;
use ou_admin::status_health::{
    InstallationHealthFinding, InstallationHealthFindings, InstallationHealthLevel, StatusHealth,
    StatusHealthReader, FINDINGS_NOT_READ_HERE, STATUS_HEALTH_CACHE_MS,
};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_security::ClientIpResolver;
use ou_testkit::trace_everything;
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Notify;

use crate::support::{cluster_key_gate, manual_clock, send, Logs, Parts, TestResult};

fn finding(level: InstallationHealthLevel) -> InstallationHealthFinding {
    InstallationHealthFinding {
        id: "queue-workers".to_string(),
        level,
    }
}

/// OneUptime Health's findings, as a test sets them, counted as they are read.
#[derive(Debug, Default)]
struct Findings {
    findings: Mutex<Vec<InstallationHealthFinding>>,
    reads: Mutex<usize>,
    failing: Mutex<bool>,
    hold: Mutex<bool>,
    started: Notify,
    go: Notify,
}

#[async_trait]
impl InstallationHealthFindings for Findings {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        *self.reads.lock() += 1;
        self.started.notify_one();
        let hold = *self.hold.lock();
        if hold {
            self.go.notified().await;
        }
        if *self.failing.lock() {
            return Err("PostgreSQL does not answer".to_string());
        }
        Ok(self.findings.lock().clone())
    }
}

/// Findings that never come.
#[derive(Debug)]
struct NeverAnswers;

#[async_trait]
impl InstallationHealthFindings for NeverAnswers {
    async fn findings(&self) -> Result<Vec<InstallationHealthFinding>, String> {
        std::future::pending().await
    }
}

#[tokio::test]
async fn is_unknown_never_ok_when_oneuptime_health_cannot_be_read_or_not_in_time() -> TestResult {
    let logs = Logs::capture();
    let (_, clock) = manual_clock();

    let failing = Arc::new(Findings::default());
    *failing.failing.lock() = true;
    let reader = StatusHealthReader::new(Some(failing), Duration::from_secs(30), clock.clone());
    assert_eq!(reader.status().await, StatusHealth::Unknown);
    assert_eq!(
        logs.count(
            "GET /status/health: OneUptime Health could not be read, so it answers unknown."
        ),
        1
    );
    assert_eq!(logs.count("PostgreSQL does not answer"), 1);

    let slow = StatusHealthReader::new(
        Some(Arc::new(NeverAnswers)),
        Duration::from_millis(10),
        clock.clone(),
    );
    assert_eq!(slow.status().await, StatusHealth::Unknown);
    assert_eq!(
        logs.count(
            "GET /status/health: OneUptime Health was not read in time, so it answers unknown."
        ),
        1
    );

    // This release does not work the findings out yet: unknown, and why.
    let unread = StatusHealthReader::new(None, Duration::from_secs(30), clock);
    assert_eq!(unread.status().await, StatusHealth::Unknown);
    assert_eq!(logs.count(FINDINGS_NOT_READ_HERE), 1);
    assert!(format!("{unread:?}").contains("StatusHealthReader"));
    Ok(())
}

#[tokio::test]
async fn is_kept_a_minute_and_worked_out_once_however_many_ask_at_once() -> TestResult {
    trace_everything();
    let (manual, clock) = manual_clock();
    let findings = Arc::new(Findings::default());
    *findings.findings.lock() = vec![finding(InstallationHealthLevel::Fix)];
    *findings.hold.lock() = true;
    let reader = StatusHealthReader::new(Some(findings.clone()), Duration::from_secs(5), clock);

    let all = async { tokio::join!(reader.status(), reader.status(), reader.status()) };
    let letting_go = async {
        findings.started.notified().await;
        tokio::task::yield_now().await;
        findings.go.notify_waiters();
    };
    let (statuses, ()) = tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(all, letting_go)
    })
    .await?;
    assert_eq!(
        statuses,
        (
            StatusHealth::Degraded,
            StatusHealth::Degraded,
            StatusHealth::Degraded
        )
    );
    assert_eq!(*findings.reads.lock(), 1);

    // Fixed meanwhile: said once the minute is over.
    *findings.hold.lock() = false;
    findings.findings.lock().clear();
    manual.advance_ms(STATUS_HEALTH_CACHE_MS - 1);
    assert_eq!(reader.status().await, StatusHealth::Degraded);
    manual.advance_ms(1);
    assert_eq!(reader.status().await, StatusHealth::Ok);
    assert_eq!(*findings.reads.lock(), 2);
    Ok(())
}

#[tokio::test]
async fn answers_503_while_something_is_to_fix_with_no_token_and_nothing_but_its_one_word(
) -> TestResult {
    trace_everything();
    let (manual, clock) = manual_clock();
    let findings = Arc::new(Findings::default());
    *findings.findings.lock() = vec![
        finding(InstallationHealthLevel::Fix),
        finding(InstallationHealthLevel::Warn),
    ];
    let mut parts = Parts::new(clock);
    parts.installation_health = Some(findings.clone());
    let router = parts.router();

    let degraded = send(&router, Request::get("/status/health").body(Body::empty())?).await?;
    assert_eq!(degraded.status, 503);
    assert_eq!(degraded.header("cache-control"), Some("no-store"));
    assert_eq!(
        degraded.header("content-type"),
        Some("application/json; charset=utf-8")
    );
    assert_eq!(degraded.json()?, json!({ "status": "degraded" }));
    assert_eq!(*findings.reads.lock(), 1);

    // As a CSV export: 200, whatever it says.
    let csv = send(
        &router,
        Request::get("/status/health?output-type=csv").body(Body::empty())?,
    )
    .await?;
    assert_eq!(csv.status, 200);
    assert_eq!(csv.body, "\"status\"\n\"degraded\"");
    assert_eq!(csv.header("content-type"), Some("text/csv; charset=utf-8"));
    assert_eq!(
        csv.header("content-disposition"),
        Some("attachment; filename=\"export.csv\"")
    );
    assert_eq!(csv.header("x-content-type-options"), Some("nosniff"));
    assert_eq!(
        csv.header("content-security-policy"),
        Some("sandbox; default-src 'none'; frame-ancestors 'none'")
    );
    assert_eq!(csv.header("cache-control"), Some("no-store"));

    findings
        .findings
        .lock()
        .retain(|finding| finding.level != InstallationHealthLevel::Fix);
    manual.advance_ms(STATUS_HEALTH_CACHE_MS);
    let ok = send(&router, Request::get("/status/health").body(Body::empty())?).await?;
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, "{\"status\":\"ok\"}");

    let unknown = send(
        &Parts::new(manual_clock().1).router(),
        Request::get("/status/health").body(Body::empty())?,
    )
    .await?;
    assert_eq!(
        (unknown.status, unknown.json()?),
        (503, json!({ "status": "unknown" }))
    );
    assert_eq!(StatusHealth::Unknown.as_str(), "unknown");
    Ok(())
}

/// The Enterprise module's license, counted as it is read.
#[derive(Debug, Default)]
struct License {
    reads: AtomicUsize,
}

#[async_trait]
impl LicenseSource for License {
    async fn license(&self) -> Option<EnterpriseLicenseFacts> {
        self.reads.fetch_add(1, Ordering::Relaxed);
        None
    }
}

/// The address says what OneUptime Health's page finds: it reads what the page reads, whether a
/// server attached that before or after it asked for the checks. What came after was read by the
/// page alone, and an expired license left the address saying that all is well.
#[tokio::test]
async fn reads_what_oneuptime_health_reads_whatever_was_attached_first() -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = AdminState::new(
        pool,
        AdminSettings {
            host: "oneuptime.acme.com".to_string(),
            encryption: EncryptionSecrets::new("the-installations-own-secret", None),
        },
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ClientIpResolver::default(),
            installation_health: None,
        },
    );
    let before = Arc::new(License::default());
    let after = Arc::new(License::default());
    for (license, state) in [
        (
            &before,
            state
                .clone()
                .with_license_source(before.clone())
                .with_pg_installation_health(HealthThresholds::default()),
        ),
        (
            &after,
            state
                .with_pg_installation_health(HealthThresholds::default())
                .with_license_source(after.clone()),
        ),
    ] {
        let router = build_admin_router(state);
        let answer = send(&router, Request::get("/status/health").body(Body::empty())?).await?;
        assert_ne!(answer.json()?, json!({ "status": "unknown" }));
        assert_eq!(license.reads.load(Ordering::Relaxed), 1);
    }
    Ok(())
}
