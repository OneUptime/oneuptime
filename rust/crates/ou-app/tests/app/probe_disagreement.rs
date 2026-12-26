//! Probes that fail what another probe of the same monitors passes, from what they post to what
//! OneUptime says of them: a probe of the server's in Health, and a project's own on its page.

use std::time::{Duration, Instant};

use axum::http::StatusCode;
use axum::Router;
use chrono::{TimeDelta, Utc};
use ou_admin::probe_fleet::read_probe_fleet;
use ou_app::features::Composition;
use ou_cache::CacheStructures;
use ou_db_ch::testing::fresh_clickhouse_tables;
use ou_domain_core::probe_valkey::read_probe_self_checks;
use serde_json::{json, Value};
use uuid::Uuid;

use crate::alerting_monitors::AlertingMonitors;
use crate::support::{
    composition, get, master_admin_cookie, on_a_stack_of_its_own, post_json, signed_in_owner,
    Services, TestResult, LIMIT,
};
use crate::without_valkey::health_that_finds;

const PROBE_KEY: &str = concat!("probe-that-", "disagrees-0123456789");

/// A probe that is connected, of the server's when it has no `project`.
async fn probe(server: &Composition, name: &str, project: Option<Uuid>) -> TestResult<Uuid> {
    let id = Uuid::new_v4();
    sqlx::query(
        r#"INSERT INTO "Probe"
             ("_id", "version", "projectId", "key", "name", "slug", "probeVersion",
              "isGlobalProbe", "connectionStatus", "lastAlive")
           VALUES ($1, 1, $2, $3, $4, $1::text, '18.8.0', $2 IS NULL, 'connected', now())"#,
    )
    .bind(id)
    .bind(project)
    .bind(format!("{PROBE_KEY}-{id}"))
    .bind(name)
    .execute(&server.datastores.postgres)
    .await?;
    Ok(id)
}

/// The probe checks each of `monitors`, and only the first answers it if `fails_the_rest`.
async fn checks(
    routes: &Router,
    probe: Uuid,
    monitors: &[Uuid],
    fails_the_rest: bool,
) -> TestResult {
    for (n, monitor) in monitors.iter().enumerate() {
        let is_online = n == 0 || !fails_the_rest;
        let check = json!({
            "probeId": probe,
            "probeKey": format!("{PROBE_KEY}-{probe}"),
            "probeMonitorResponse": {
                "monitorId": monitor, "monitorStepId": "step", "probeId": probe,
                "isOnline": is_online,
                "failureCause": if is_online { "" } else { "It does not answer." },
                "monitoredAt": Utc::now(),
            },
        });
        let path = "/probe-ingest/probe/response/ingest";
        let answer = post_json(routes, path, &check, &[]).await?;
        assert_eq!(answer.status, StatusCode::OK, "{}", answer.body);
    }
    Ok(())
}

/// Eleven monitors that three probes check: one passes every check, and two pass one alone. They
/// are named, on a server with Valkey and on one without, and ten minutes later they are not.
#[test]
fn probes_that_fail_what_another_passes_are_named_until_ten_minutes_after() -> TestResult {
    on_a_stack_of_its_own(|| async {
        for has_valkey in [true, false] {
            let Some(services) = Services::start().await? else {
                return Ok(());
            };
            let tables = ["MetricItemV3", "MonitorLogV4"];
            let Some((clickhouse, _)) = fresh_clickhouse_tables(&tables).await? else {
                return Ok(());
            };
            let mut settings = vec![
                ("APP_ROLE", "all"),
                ("CLICKHOUSE_DATABASE", clickhouse.database()),
            ];
            if !has_valkey {
                settings.push(("VALKEY_HOST", ""));
            }
            let server = composition(&services, &settings).await?;
            assert_eq!(server.datastores.cache.is_some(), has_valkey);
            let (routes, _) = server.mount().await?;
            let pool = &server.datastores.postgres;

            let project = Uuid::new_v4();
            let owner = signed_in_owner(pool, &server.env, Uuid::new_v4(), project).await?;
            let good = probe(&server, "Frankfurt", None).await?;
            let bad = probe(&server, "New York", None).await?;
            let of_the_project = probe(&server, "Office", Some(project)).await?;
            let of_this_project = AlertingMonitors::of(pool, project).await?;
            let mut monitors = Vec::new();
            for n in 0..11 {
                let host = json!({ "_type": "Hostname", "value": format!("shop-{n}.example.com") });
                let is_offline = json!({ "checkOn": "Is Online", "filterType": "False" });
                let step = ("monitorDestination", host);
                let monitor = of_this_project
                    .add(&format!("Shop {n}"), "Ping", step, is_offline)
                    .await?;
                sqlx::query(
                    r#"INSERT INTO "MonitorProbe"
                         ("version", "projectId", "monitorId", "probeId", "isEnabled")
                       SELECT 1, $1, $2, unnest($3::uuid[]), TRUE"#,
                )
                .bind(project)
                .bind(monitor)
                .bind([good, bad, of_the_project].as_slice())
                .execute(pool)
                .await?;
                monitors.push(monitor);
            }

            checks(&routes, good, &monitors, false).await?;
            let cache = server.datastores.cache_backend();
            for monitor in &monitors {
                let seen_up = format!("probe-agreement-up:{monitor}");
                let started = Instant::now();
                while cache.hash_entries(&seen_up).await?.is_empty() {
                    assert!(started.elapsed() < LIMIT, "{monitor} was not seen up");
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
            }
            checks(&routes, bad, &monitors, true).await?;
            checks(&routes, of_the_project, &monitors, true).await?;

            let admin = master_admin_cookie(pool, &server.env).await?;
            let named = format!("probe-disagreement-{bad}");
            let health = health_that_finds(&routes, &admin, &[&named]).await?;
            let findings = health["findings"].to_string();
            let not_named = format!("probe-disagreement-{good}");
            assert!(!findings.contains(&not_named), "{findings}");

            let page = format!("/api/probe/{of_the_project}/self-checks");
            let tenant = project.to_string();
            let as_owner = [("cookie", owner.as_str()), ("tenantid", tenant.as_str())];
            let expected = json!({
                "checkCount": 11, "failedCheckCount": 10, "monitorCount": 10, "failedPercent": 90,
            });
            let started = Instant::now();
            loop {
                let said = get(&routes, &page, &as_owner).await?;
                assert_eq!(said.status, StatusCode::OK, "{}", said.body);
                if said.json()?["disagreement"] == expected {
                    break;
                }
                assert!(started.elapsed() < LIMIT, "{}", said.body);
                tokio::time::sleep(Duration::from_millis(50)).await;
            }

            let later = Utc::now() + TimeDelta::minutes(10);
            let fleet = read_probe_fleet(pool, cache.as_ref(), later).await?;
            assert_eq!(fleet.len(), 2);
            let is_named = fleet.iter().any(|probe| probe.disagreement.is_some());
            assert!(!is_named, "ten minutes after: {fleet:?}");
            let id = of_the_project.to_string();
            let page = read_probe_self_checks(Some(&cache), &id, later.timestamp_millis()).await;
            assert_eq!(page["disagreement"], Value::Null, "ten minutes after");
            server.gate.begin_shutdown();
            server.drain_background_tasks(Duration::from_secs(5)).await;
        }
        Ok(())
    })
}
