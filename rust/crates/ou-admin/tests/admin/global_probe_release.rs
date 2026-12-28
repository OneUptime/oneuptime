//! The global probes' releases (#14998, the `global-probes` row of table 2;
//! the Node release's `globalProbeReleaseFindings`, #12772): what the
//! connected global probes and their copies last reported, on a real
//! PostgreSQL and Valkey.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use serde_json::json;
use uuid::Uuid;

use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// A global probe that reports a release a minor release behind the
/// server's is worth a look; one whose copies run two releases side by
/// side, each named; one on the server's release, or not connected, is said
/// nothing of. Keys of this test's own, taken out after.
#[tokio::test]
async fn a_global_probe_on_another_release_or_with_copies_on_two_is_said() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let (behind, mixed, current, gone) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug",
                                "probeVersion", "reportedVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, NOW(), NOW(), 1, 'k1', 'US-East', 'us-east', '1.0.0', '18.3.4', TRUE, 'connected', NOW()),
                  ($2, NOW(), NOW(), 1, 'k2', 'EU-West', 'eu-west', '1.0.0', '18.4.0', TRUE, 'connected', NOW()),
                  ($3, NOW(), NOW(), 1, 'k3', 'AP-South', 'ap-south', '1.0.0', '18.4.2', TRUE, 'connected', NOW()),
                  ($4, NOW(), NOW(), 1, 'k4', 'Gone', 'gone', '1.0.0', '17.0.0', TRUE, 'disconnected', NOW())"#,
    )
    .bind(behind)
    .bind(mixed)
    .bind(current)
    .bind(gone)
    .execute(&pool)
    .await?;
    // EU-West's two copies, as the probes' reports keep them: one on 18.3.0
    // up for two hours, one on 18.4.0 up for an hour.
    let now = Utc::now();
    let report = |instance: &str, hostname: &str, release: &str, uptime: u64| {
        json!({
            "instanceId": instance,
            "hostname": hostname,
            "reportedVersion": release,
            "reportedAt": now.to_rfc3339(),
            "receivedAt": now.to_rfc3339(),
            "uptimeSeconds": uptime,
            "monitoringWorkers": 5,
            "monitorFetchLimit": 50,
        })
        .to_string()
    };
    let key = format!("probe-replica-diagnostics:{mixed}");
    for (instance, hostname, release, uptime) in [
        ("copy-1", "eu-west-7d9f-abc", "18.3.0", 7200),
        ("copy-2", "eu-west-7d9f-def", "18.4.0", 3600),
    ] {
        valkey
            .hash_set_with_expiry(
                &key,
                instance,
                &report(instance, hostname, release, uptime),
                Duration::from_secs(300),
            )
            .await?;
    }

    let evaluated = PgInstallationHealthFindings::new(pool.clone())
        .with_app_version("18.4.0")
        .with_install_kind(InstallKind::Kubernetes)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .evaluate_detailed()
        .await;
    valkey.delete(&key).await?;
    assert!(
        evaluated
            .checked
            .iter()
            .any(|check| check == "global-probes"),
        "{:?}",
        evaluated.unchecked
    );
    let releases: Vec<&str> = ids(&evaluated)
        .into_iter()
        .filter(|id| id.starts_with("global-probe-release-"))
        .collect();
    assert_eq!(
        releases.len(),
        2,
        "the probe behind and the one with mixed copies: {:?}",
        ids(&evaluated)
    );
    let behind_found = evaluated
        .findings
        .iter()
        .find(|finding| finding.id == format!("global-probe-release-{behind}"))
        .ok_or("the probe a minor release behind")?;
    assert_eq!(behind_found.level, InstallationHealthLevel::Warn);
    assert_eq!(
        behind_found.sentence,
        "Global probe US-East runs 18.3.4; this OneUptime runs 18.4.0."
    );
    assert!(behind_found
        .fix_sentence
        .as_deref()
        .is_some_and(|fix| fix.starts_with("Run helm upgrade")));
    assert_eq!(
        behind_found.admin_path.as_deref(),
        Some("/admin/health/versions")
    );
    let mixed_found = evaluated
        .findings
        .iter()
        .find(|finding| finding.id == format!("global-probe-release-{mixed}"))
        .ok_or("the probe whose copies differ")?;
    assert_eq!(
        mixed_found.sentence,
        "The replicas of global probe EU-West run different releases: eu-west-7d9f-abc 18.3.0, eu-west-7d9f-def 18.4.0. This OneUptime runs 18.4.0."
    );

    // On a test build of the server, nothing is compared.
    let test_build = PgInstallationHealthFindings::new(pool)
        .with_app_version("18.4.0-test")
        .evaluate_detailed()
        .await;
    assert!(!ids(&test_build)
        .iter()
        .any(|id| id.starts_with("global-probe-release-")));
    Ok(())
}
