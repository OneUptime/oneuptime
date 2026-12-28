//! The global probes that are behind (#14998, the `global-probes` row of
//! table 2; the Node release's `probeFindings`, #9488, #9499, #12962): what
//! `Probe:UpdateBehind` keeps on each connected global probe, and how its
//! copies say it runs, on a real PostgreSQL and Valkey.

use std::sync::Arc;
use std::time::Duration;

use chrono::Utc;
use ou_admin::certificates::EncryptionSecrets;
use ou_admin::health_findings::{InstallationHealthReport, PgInstallationHealthFindings};
use ou_admin::status_health::InstallationHealthLevel;
use ou_admin::support_bundle_probes::{global_probes_behind_section, probe_fleet_diagnostics};
use ou_cache::{CacheBackend, CacheStructures, ValkeyCacheBackend};
use ou_config::setup::InstallKind;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::audit_coverage::state_with_pg;
use crate::support::TestResult;

fn ids(report: &InstallationHealthReport) -> Vec<&str> {
    report
        .findings
        .iter()
        .map(|finding| finding.id.as_str())
        .collect()
}

/// Two connected global probes are behind: probe-2 of Docker Compose on its
/// monitors, by eleven hours, and the chart's probe on its network devices.
/// Each is told its own setting. A probe that keeps up, or one that is not
/// connected, is said nothing of. Keys of this test's own, taken out after.
#[tokio::test]
async fn the_global_probes_behind_are_said_with_their_own_settings() -> TestResult {
    let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
        return Ok(());
    };
    let Some(url) = ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)? else {
        return Ok(());
    };
    let valkey = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let (compose, chart, on_time, gone) = (
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
        Uuid::new_v4(),
    );
    sqlx::query(
        r#"INSERT INTO "Probe" ("_id", "createdAt", "updatedAt", "version", "key", "name", "slug",
                                "probeVersion", "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, NOW() - INTERVAL '3 minutes', NOW(), 1, 'k1', 'EU-West', 'eu-west', '1.0.0', TRUE, 'connected', NOW()),
                  ($2, NOW() - INTERVAL '2 minutes', NOW(), 1, 'k2', 'Chart probe', 'chart-probe', '1.0.0', TRUE, 'connected', NOW()),
                  ($3, NOW() - INTERVAL '1 minute', NOW(), 1, 'k3', 'On time', 'on-time', '1.0.0', TRUE, 'connected', NOW()),
                  ($4, NOW(), NOW(), 1, 'k4', 'Gone', 'gone', '1.0.0', TRUE, 'disconnected', NOW())"#,
    )
    .bind(compose)
    .bind(chart)
    .bind(on_time)
    .bind(gone)
    .execute(&pool)
    .await?;
    // What Probe:UpdateBehind keeps: late at readings since half an hour
    // ago, the longest-waiting check due eleven hours before the last.
    sqlx::query(
        r#"UPDATE "Probe" SET "checksLateSince" = NOW() - INTERVAL '30 minutes',
                              "checksLastLateAt" = NOW() - INTERVAL '10 seconds',
                              "checksLastLateDueAt" = NOW() - INTERVAL '10 seconds' - INTERVAL '11 hours'
           WHERE "_id" = ANY($1)"#,
    )
    .bind(vec![compose, gone])
    .execute(&pool)
    .await?;
    sqlx::query(
        r#"UPDATE "Probe" SET "devicePollsLateSince" = NOW() - INTERVAL '20 minutes',
                              "devicePollsLastLateAt" = NOW() - INTERVAL '10 seconds'
           WHERE "_id" = $1"#,
    )
    .bind(chart)
    .execute(&pool)
    .await?;
    // Late at one reading only: not behind yet.
    sqlx::query(
        r#"UPDATE "Probe" SET "checksLateSince" = NOW() - INTERVAL '5 seconds',
                              "checksLastLateAt" = NOW() - INTERVAL '5 seconds'
           WHERE "_id" = $1"#,
    )
    .bind(on_time)
    .execute(&pool)
    .await?;
    // How each says it runs, as the probes' reports keep it in Valkey.
    let now = Utc::now();
    let report = |extra: serde_json::Value| {
        let mut report = json!({
            "instanceId": "copy-1",
            "hostname": "copy-1",
            "reportedAt": now.to_rfc3339(),
            "receivedAt": now.to_rfc3339(),
            "monitoringWorkers": 5,
            "monitorFetchLimit": 50,
        });
        if let (Some(report), Some(extra)) = (report.as_object_mut(), extra.as_object()) {
            report.extend(extra.clone());
        }
        report.to_string()
    };
    let keys = [
        (
            format!("probe-replica-diagnostics:{compose}"),
            report(json!({ "configEnvPrefix": "GLOBAL_PROBE_2" })),
        ),
        (
            format!("probe-replica-diagnostics:{chart}"),
            report(
                json!({ "helmDeployment": { "valuesPath": "probes.eu", "autoscaler": "none" } }),
            ),
        ),
    ];
    for (key, value) in &keys {
        valkey
            .hash_set_with_expiry(key, "copy-1", value, Duration::from_secs(300))
            .await?;
    }

    let evaluated = PgInstallationHealthFindings::new(pool.clone())
        .with_install_kind(InstallKind::DockerCompose)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>)
        .evaluate_detailed()
        .await;
    // The support bundle says of each how it is run, as its copies say it.
    let secrets = EncryptionSecrets::new("an encryption secret", None);
    let state = state_with_pg(pool.clone(), secrets)
        .with_cache(Arc::clone(&valkey) as Arc<dyn CacheBackend>);
    let bundled = global_probes_behind_section(&state, Utc::now()).await;
    let fleet = probe_fleet_diagnostics(&state, Utc::now()).await;
    for (key, _) in &keys {
        valkey.delete(key).await?;
    }
    let bundled = bundled.as_array().ok_or("the probes behind")?;
    let run: Vec<_> = bundled
        .iter()
        .map(|probe| {
            let work = probe["work"].as_str();
            (probe["id"].as_str(), work, probe["helm"].clone())
        })
        .collect();
    let by_the_chart = json!({
        "valuesPath": "probes.eu", "autoscaler": "none", "maxReplicas": null, "running": 1,
    });
    let (compose_id, chart_id) = (compose.to_string(), chart.to_string());
    assert_eq!(
        run,
        [
            (
                Some(compose_id.as_str()),
                Some("monitorChecks"),
                Value::Null
            ),
            (Some(chart_id.as_str()), Some("devicePolls"), by_the_chart),
        ]
    );
    assert_eq!(bundled[0]["configEnvPrefix"], "GLOBAL_PROBE_2");
    let deployments: Vec<&Value> = fleet["probes"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|probe| probe["probeId"] == chart_id.as_str())
        .map(|probe| &probe["replicas"][0]["helmDeployment"])
        .collect();
    let deployment =
        json!({ "valuesPath": "probes.eu", "autoscaler": "none", "maxReplicas": null });
    assert_eq!(deployments, [&deployment]);
    assert!(
        evaluated
            .checked
            .iter()
            .any(|check| check == "global-probes"),
        "{:?}",
        evaluated.unchecked
    );
    let behind: Vec<&str> = ids(&evaluated)
        .into_iter()
        .filter(|id| {
            id.starts_with("global-probe-behind") || id.starts_with("global-probe-devices-behind")
        })
        .collect();
    // Behind longest first.
    assert_eq!(
        behind,
        vec![
            format!("global-probe-behind-{compose}"),
            format!("global-probe-devices-behind-{chart}"),
        ],
        "{:?}",
        ids(&evaluated)
    );
    let monitors = evaluated
        .findings
        .iter()
        .find(|finding| finding.id == format!("global-probe-behind-{compose}"))
        .ok_or("the probe behind on its monitors")?;
    assert_eq!(monitors.level, InstallationHealthLevel::Warn);
    assert!(
        monitors
            .sentence
            .starts_with("EU-West is behind by 11 hours: since "),
        "{}",
        monitors.sentence
    );
    assert_eq!(
        monitors.fix_sentence.as_deref(),
        Some("Give the probe more CPU and memory, or let it check more monitors at once: raise GLOBAL_PROBE_2_MONITORING_WORKERS in config.env.")
    );
    let devices = evaluated
        .findings
        .iter()
        .find(|finding| finding.id == format!("global-probe-devices-behind-{chart}"))
        .ok_or("the probe behind on its devices")?;
    assert!(devices
        .sentence
        .starts_with("Chart probe is behind on its network devices: since "));
    assert_eq!(
        devices.fix_sentence.as_deref(),
        Some("Let the probe poll more devices at once, and give it the CPU to match: raise probes.eu.networkDevicePollConcurrency in the Helm values.")
    );
    Ok(())
}
