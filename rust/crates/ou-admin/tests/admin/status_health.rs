//! What `/status/health` says (#12838), as `StatusHealthRoute.test.ts` holds it.

use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use axum::body::Body;
use axum::http::Request;
use chrono::{Duration as ChronoDuration, Utc};
use ou_admin::admin_configuration::AdminConfigSnapshot;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::enterprise_license::{EnterpriseLicenseFacts, LicenseSource};
use ou_admin::health_findings::HealthThresholds;
use ou_admin::status_health::{
    InstallationHealthFinding, InstallationHealthFindings, InstallationHealthLevel, StatusHealth,
    StatusHealthReader, FINDINGS_NOT_READ_HERE, STATUS_HEALTH_CACHE_MS,
};
use ou_admin::{build_admin_router, AdminServices, AdminSettings, AdminState};
use ou_base_api::{InMemoryAuthResolver, UserSessionClaims};
use ou_config::EnvSource;
use ou_security::ClientIpResolver;
use ou_testkit::trace_everything;
use parking_lot::Mutex;
use serde_json::json;
use tokio::sync::Notify;

use crate::support::{
    cluster_key_gate, manual_clock, seed_master_admin, send, Logs, Parts, TestResult,
};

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

#[derive(Debug)]
struct ExpiredLicenseSource;

#[async_trait]
impl LicenseSource for ExpiredLicenseSource {
    async fn license(&self) -> Option<EnterpriseLicenseFacts> {
        Some(EnterpriseLicenseFacts {
            status: "expired".to_string(),
            expires_at: Some(Utc::now() - ChronoDuration::days(2)),
            ..EnterpriseLicenseFacts::default()
        })
    }
}

/// Audit Round 5 (`A5-T1-05`): calling `.with_pg_installation_health(...)` BEFORE attaching
/// health sources such as `with_license_source` must still surface `Fix`-level findings on
/// `GET /status/health` (`503 {"status": "degraded"}`).
#[tokio::test]
async fn audit5_status_health_reflects_sources_attached_after_with_pg_installation_health(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let state = AdminState::new(
        pool,
        AdminSettings {
            host: "status.oneuptime.test".to_string(),
            encryption: EncryptionSecrets::new(
                "a5-t1-05-enc-secret-32-bytes-ok!!".to_string(),
                None,
            ),
        },
        AdminServices {
            cluster_key: cluster_key_gate(),
            rate_limit_store: None,
            client_ip: ClientIpResolver::default(),
            installation_health: None,
        },
    )
    // Intentionally mirror `ou-app`'s historical builder order: call
    // `with_pg_installation_health` BEFORE attaching `with_license_source`.
    .with_pg_installation_health(HealthThresholds::default())
    .with_license_source(Arc::new(ExpiredLicenseSource));

    // Both direct `state.status_health` and the built router report degraded (503).
    assert_eq!(state.status_health.status().await, StatusHealth::Degraded);

    let router = build_admin_router(state);
    let resp = send(&router, Request::get("/status/health").body(Body::empty())?).await?;
    assert_eq!(resp.status, 503);
    assert_eq!(resp.json()?, json!({ "status": "degraded" }));
    Ok(())
}

/// Audit Round 5 (`A5-T1-06`): `/api/admin/self-monitoring` reads `DISABLE_TELEMETRY_INGESTION`
/// (not `DISABLE_TELEMETRY`), so `DISABLE_TELEMETRY=true` yields `isTelemetryIngestionDisabled: false`
/// while `DISABLE_TELEMETRY_INGESTION=true` yields `isTelemetryIngestionDisabled: true`.
#[tokio::test]
async fn audit5_self_monitoring_checks_disable_telemetry_ingestion_not_disable_telemetry(
) -> TestResult {
    let (_db, pool) = ou_testkit::or_skip!(ou_db_pg::testing::fresh_pool().await?);
    let admin_id = seed_master_admin(&pool).await?;
    let resolver = Arc::new(InMemoryAuthResolver::new("a5-t1-06-jwt-secret"));
    let jwt = resolver.sign_user_jwt(&UserSessionClaims {
        user_id: admin_id.to_string(),
        session_id: None,
        is_master_admin: true,
        exp: Some((Utc::now() + ChronoDuration::hours(1)).timestamp()),
    })?;
    let auth_header = format!("Bearer {jwt}");

    let query_flag = |env_pairs: &[(&str, &str)]| {
        let pool = pool.clone();
        let resolver = Arc::clone(&resolver);
        let auth_header = auth_header.clone();
        let pairs: Vec<(String, String)> = env_pairs
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect();
        async move {
            let env = EnvSource::from_pairs(pairs);
            let snapshot = AdminConfigSnapshot::from_env(&env);
            let state = AdminState::new(
                pool,
                AdminSettings {
                    host: "admin.oneuptime.test".to_string(),
                    encryption: EncryptionSecrets::new(
                        "a5-t1-06-enc-secret-32-bytes-ok!!".to_string(),
                        None,
                    ),
                },
                AdminServices {
                    cluster_key: cluster_key_gate(),
                    rate_limit_store: None,
                    client_ip: ClientIpResolver::default(),
                    installation_health: None,
                },
            )
            .with_auth_resolver(resolver)
            .with_config_snapshot(snapshot);
            let router = build_admin_router(state);
            let resp = send(
                &router,
                Request::get("/api/admin/self-monitoring")
                    .header("authorization", auth_header)
                    .body(Body::empty())?,
            )
            .await?;
            assert_eq!(resp.status, 200, "unexpected body: {}", resp.body);
            let body = resp.json()?;
            Ok::<bool, Box<dyn std::error::Error + Send + Sync>>(
                body["isTelemetryIngestionDisabled"]
                    .as_bool()
                    .ok_or("missing isTelemetryIngestionDisabled")?,
            )
        }
    };

    // Docker Compose default: DISABLE_TELEMETRY=true only disables outbound OTLP export, not ingestion.
    assert!(!query_flag(&[("DISABLE_TELEMETRY", "true")]).await?);

    // Explicitly stopping ingestion sets isTelemetryIngestionDisabled = true.
    assert!(query_flag(&[("DISABLE_TELEMETRY_INGESTION", "true")]).await?);
    Ok(())
}
