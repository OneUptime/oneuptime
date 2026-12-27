//! What a probe does again and again - its collections without an agent, and the checks of
//! OpenStack clouds - it is told the time of, so that it asks then and not before (#20725).

use crate::openstack_checks_work::insert_record;
use crate::probe_work_claims_on_postgres::{
    insert_probe, insert_project, post_json, setup_pg, test_secret, TestResult,
};
use axum::http::StatusCode;
use axum::Router;
use chrono::{DateTime, TimeDelta, Utc};
use ou_cache::{CacheBackend, LocalCacheBackend};
use ou_ingest::probe_heartbeat::ProbeHeartbeatStores;
use ou_ingest::probe_ingest;
use ou_monitor::monitor_keys::KeySecrets;
use ou_monitor::probe_extras::ProbePendingWorkHints;
use ou_probe::pending_work::{ProbePendingWorkFeature, ProbePendingWorkGate};
use ou_telemetry::auth::TelemetryIngestionSwitch;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::error::Error;
use std::sync::Arc;
use std::time::{Duration, Instant};
use uuid::Uuid;

type Fallible<T> = Result<T, Box<dyn Error + Send + Sync>>;

const KEY: &str = "key-of-the-probe";

/// Something that a probe does again and again.
struct Kind {
    /// Its name in the hints, and where a probe asks for it.
    feature: &'static str,
    route: &'static str,
    table: &'static str,
    /// The columns with the time that it is due and with its probe.
    due: &'static str,
    probe: &'static str,
    /// What is saved of one that is halted.
    halted: &'static str,
}

impl Kind {
    const fn collected(feature: &'static str, route: &'static str, table: &'static str) -> Self {
        Self {
            feature,
            route,
            table,
            due: "nextCollectionAt",
            probe: "collectionProbeId",
            halted: r#""nextCollectionAt" = NULL, "collectionStatus" = 'AuthFailed'"#,
        }
    }
}

const KINDS: [Kind; 6] = [
    Kind::collected("hostCollection", "/probe/host/work", "Host"),
    Kind::collected("vmware", "/probe/vmware/work", "VMwareVCenter"),
    Kind::collected("xcpNg", "/probe/xcp-ng/work", "XcpNgConnection"),
    Kind::collected(
        "storageArray",
        "/probe/storage-array/work",
        "StorageArrayConnection",
    ),
    Kind::collected("openStackWork", "/probe/openstack/work", "OpenStackCloud"),
    Kind {
        feature: "openStackChecks",
        route: "/probe/openstack/checks/work",
        table: "OpenStackCloudCheck",
        due: "nextApiCheckAt",
        probe: "probeId",
        halted: r#""isApiCheckEnabled" = false"#,
    },
];

/// A project with one record of each kind, all of them its probe's and never done yet.
struct Site {
    _database: ou_testkit::TestPgDatabase,
    pool: PgPool,
    cache: Arc<dyn CacheBackend>,
    router: Router,
    project: Uuid,
    probe: Uuid,
}

impl Site {
    /// `None` to skip.
    async fn new(keeps_no_telemetry: bool) -> Fallible<Option<Self>> {
        let Some((database, pool, state, _, _)) = setup_pg().await? else {
            return Ok(None);
        };
        let project = insert_project(&pool).await?;
        let probe = insert_probe(&pool, Some(project), KEY, false).await?;
        let cache: Arc<dyn CacheBackend> = Arc::new(LocalCacheBackend::new(64));
        let heartbeats = ProbeHeartbeatStores::production(
            pool.clone(),
            KeySecrets::new(test_secret(), None),
            Arc::clone(&cache),
            None,
            Some(ProbePendingWorkHints::new(Some(Arc::clone(&cache)))),
        );
        let switch = TelemetryIngestionSwitch::new(keeps_no_telemetry);
        let state = state
            .with_heartbeat_stores(heartbeats)
            .with_ingestion_switch(Arc::new(switch));

        let shared = json!({
            "version": 1, "projectId": project, "name": "Berlin", "collectionProbeId": probe,
        });
        let cloud = Uuid::new_v4();
        for (table, columns) in [
            (
                "Host",
                json!({
                    "_id": Uuid::new_v4(), "slug": "web-1", "hostIdentifier": "web-1",
                    "collectionMethod": "Probe",
                }),
            ),
            (
                "VMwareVCenter",
                json!({
                    "_id": Uuid::new_v4(), "slug": "berlin", "collectionMethod": "Probe",
                    "vcenterUrl": "https://vc.example.com",
                }),
            ),
            (
                "XcpNgConnection",
                json!({
                    "_id": Uuid::new_v4(), "address": "https://xo.example.com",
                    "connectionType": "XenOrchestra",
                }),
            ),
            ("StorageArrayConnection", storage_array(Uuid::new_v4())),
            (
                "OpenStackCloud",
                json!({
                    "_id": cloud, "slug": "berlin", "collectionMethod": "Probe",
                    "authUrl": "https://keystone.example.com:5000",
                }),
            ),
        ] {
            insert_record(&pool, table, &shared, columns).await?;
        }
        let shared = json!({ "version": 1, "projectId": project });
        let check = json!({
            "_id": Uuid::new_v4(), "openStackCloudId": cloud, "probeId": probe,
            "isApiCheckEnabled": true,
        });
        insert_record(&pool, "OpenStackCloudCheck", &shared, check).await?;
        Ok(Some(Self {
            _database: database,
            pool,
            cache,
            router: probe_ingest::router(state),
            project,
            probe,
        }))
    }

    async fn write(&self, sql: &str) -> TestResult {
        let written = sqlx::query(sqlx::AssertSqlSafe(sql.to_string()));
        written.execute(&self.pool).await?;
        Ok(())
    }

    /// Asks as the probe does, which says `body` of itself.
    async fn ask(&self, route: &str, mut body: Value) -> Fallible<Value> {
        body["probeId"] = json!(self.probe);
        body["probeKey"] = json!(KEY);
        let (status, answer) = post_json(&self.router, route, body).await?;
        assert_eq!(status, StatusCode::OK, "{route}: {answer}");
        Ok(answer)
    }

    /// Asks for work of `kind`, of which there is none, and returns in how many seconds the probe
    /// is told that the next is due.
    async fn told_the_next_of(&self, kind: &Kind, running: Value) -> Fallible<Option<i64>> {
        let work = self.ask(kind.route, running).await?;
        let lists = work.as_object().into_iter().flat_map(Map::values);
        assert!(lists.clone().all(|list| *list == json!([])), "{work}");
        assert_eq!(lists.count(), 2, "{work}");
        let told = self.ask("/probe/pending-work", json!({})).await?;
        assert_eq!(told["pendingWork"][kind.feature], false, "{told}");
        let due_in_ms = told["pendingWorkDueInMs"][kind.feature].as_i64();
        Ok(due_in_ms.map(|due| (due + 999) / 1000))
    }

    /// Makes what the server keeps `time` older, as if that had gone by.
    async fn let_pass(&self, time: Duration) -> TestResult {
        sqlx::query(
            r#"UPDATE "Host" SET "nextCollectionAt" = "nextCollectionAt" - make_interval(secs => $1)"#,
        )
        .bind(time.as_secs_f64())
        .execute(&self.pool)
        .await?;
        let key = ProbePendingWorkHints::key_for(&self.probe.to_string());
        let Some(hints) = self.cache.get(&key).await? else {
            return Ok(());
        };
        let mut hints: Value = serde_json::from_str(&hints)?;
        let time = i64::try_from(time.as_millis())?;
        for kept in ["dueAtMs", "workAtMs", "emptyAtMs", "markedAtMs"] {
            let kept = hints.get_mut(kept).and_then(Value::as_object_mut);
            for at in kept.into_iter().flat_map(Map::values_mut) {
                *at = json!(at.as_i64().unwrap_or_default() - time);
            }
        }
        let kept_for = Duration::from_secs(300);
        self.cache.set(&key, hints.to_string(), kept_for).await?;
        Ok(())
    }
}

fn storage_array(id: Uuid) -> Value {
    json!({
        "_id": id, "address": "https://array.example.com", "storageSystem": "NetAppOntap",
        "username": "monitor",
    })
}

#[tokio::test]
async fn a_probe_is_told_when_the_next_of_each_kind_is_due() -> TestResult {
    let Some(site) = Site::new(false).await? else {
        return Ok(());
    };
    let other = insert_probe(&site.pool, Some(site.project), "key-of-another", false).await?;
    for kind in &KINDS {
        let Kind {
            table, due, probe, ..
        } = kind;
        let in_seven_minutes = Some(7 * 60);
        for (change, told) in [
            (
                format!(r#"UPDATE "{table}" SET "{due}" = now() + interval '7 minutes'"#),
                in_seven_minutes,
            ),
            // None that is another probe's, of a blocked project, or halted.
            (
                format!(r#"UPDATE "{table}" SET "{probe}" = '{other}'"#),
                None,
            ),
            (
                format!(r#"UPDATE "{table}" SET "{probe}" = '{}'"#, site.probe),
                in_seven_minutes,
            ),
            (
                r#"UPDATE "Project" SET "isBlocked" = true"#.to_string(),
                None,
            ),
            (
                r#"UPDATE "Project" SET "isBlocked" = false"#.to_string(),
                in_seven_minutes,
            ),
            (format!(r#"UPDATE "{table}" SET {}"#, kind.halted), None),
        ] {
            site.write(&change).await?;
            let next = site.told_the_next_of(kind, json!({})).await?;
            let differs = next.zip(told).map(|(next, told)| told - next);
            assert_eq!(next.is_some(), told.is_some(), "{change}: {next:?}");
            assert!(differs.unwrap_or(0) < 30, "{change}: {next:?}");
        }
    }

    // Of the two checks of a cloud, the first that is due counts.
    site.write(
        r#"UPDATE "OpenStackCloudCheck"
           SET "isApiCheckEnabled" = true, "nextApiCheckAt" = now() + interval '7 minutes',
               "isLifecycleCheckEnabled" = true, "nextLifecycleCheckAt" = now() + interval '3 minutes'"#,
    )
    .await?;
    let next = site.told_the_next_of(&KINDS[5], json!({})).await?;
    assert!(
        next.is_some_and(|next| (150..=180).contains(&next)),
        "{next:?}"
    );
    Ok(())
}

/// The probe asks every ten seconds for what its server says there is, and the host is first due
/// between two of them.
#[tokio::test]
async fn a_host_that_is_set_to_one_minute_is_collected_every_minute() -> TestResult {
    let Some(site) = Site::new(false).await? else {
        return Ok(());
    };
    site.write(
        r#"UPDATE "Host" SET "collectionIntervalInMinutes" = 1,
                             "nextCollectionAt" = now() + interval '3 seconds'"#,
    )
    .await?;
    let (gate, hosts) = (
        ProbePendingWorkGate::new(),
        ProbePendingWorkFeature::HostCollection,
    );
    let (started, mut went_by) = (Instant::now(), Duration::ZERO);
    let mut collected_at = Vec::new();
    for second in (0..600).step_by(10) {
        let now_ms = second * 1000;
        let hints = site.ask("/probe/pending-work", json!({})).await?;
        gate.update_from_alive_response(&hints, now_ms);
        if gate.should_poll(hosts, false, None, now_ms) {
            gate.mark_polled(hosts, now_ms);
            let work = site.ask("/probe/host/work", json!({})).await?;
            if work["collections"] != json!([]) {
                collected_at.push(second);
            }
        }
        let until_the_next = Duration::from_secs(second + 10)
            .saturating_sub(started.elapsed())
            .saturating_sub(went_by);
        site.let_pass(until_the_next).await?;
        went_by += until_the_next;
    }
    let every_minute: Vec<u64> = (10..600).step_by(60).collect();
    assert_eq!(collected_at, every_minute);
    Ok(())
}

/// One that starts late keeps the time of those after it. One that is so late that it would be
/// followed by the next at once counts from now, and nothing that was missed is made up for.
#[tokio::test]
async fn the_next_collection_is_due_an_interval_after_this_one_was() -> TestResult {
    let Some(site) = Site::new(false).await? else {
        return Ok(());
    };
    let interval = TimeDelta::minutes(5);
    for (late, keeps_the_time) in [
        (TimeDelta::seconds(9), true),
        (TimeDelta::minutes(2), true),
        (TimeDelta::minutes(4), false),
        (TimeDelta::hours(30), false),
    ] {
        let asked_from = Utc::now();
        let due = DateTime::from_timestamp((asked_from - late).timestamp(), 0).ok_or("no time")?;
        sqlx::query(
            r#"UPDATE "Host" SET "collectionIntervalInMinutes" = 5, "nextCollectionAt" = $1"#,
        )
        .bind(due)
        .execute(&site.pool)
        .await?;
        let work = site.ask("/probe/host/work", json!({})).await?;
        assert_eq!(work["collections"].as_array().map(Vec::len), Some(1));
        let next: DateTime<Utc> = sqlx::query_scalar(r#"SELECT "nextCollectionAt" FROM "Host""#)
            .fetch_one(&site.pool)
            .await?;
        if keeps_the_time {
            assert_eq!(next, due + interval, "late by {late}");
        } else {
            let from = asked_from + interval - TimeDelta::seconds(1);
            assert!(next >= from && next <= Utc::now() + interval, "{next}");
        }
    }
    Ok(())
}

/// A probe that collects as many as it can asks again as soon as it is done with one.
#[tokio::test]
async fn a_probe_with_its_hands_full_is_told_that_more_is_due() -> TestResult {
    let Some(site) = Site::new(false).await? else {
        return Ok(());
    };
    let arrays = &KINDS[3];
    let running = [Uuid::new_v4(), Uuid::new_v4()];
    for id in running {
        let shared = json!({
            "version": 1, "projectId": site.project, "name": id,
            "collectionProbeId": site.probe,
        });
        insert_record(&site.pool, arrays.table, &shared, storage_array(id)).await?;
    }
    let running = json!({ "runningStorageArrayConnectionIds": running });
    assert_eq!(site.told_the_next_of(arrays, running).await?, Some(0));
    Ok(())
}

/// Nothing of a collection or of a check would be kept, so no customer's system is asked. Whether
/// a connection works is still tested for whoever asks.
#[tokio::test]
async fn nothing_is_collected_or_checked_while_telemetry_is_switched_off() -> TestResult {
    let Some(site) = Site::new(true).await? else {
        return Ok(());
    };
    for kind in &KINDS {
        let next = site.told_the_next_of(kind, json!({})).await?;
        assert_eq!(next, None, "{}", kind.feature);
    }
    let shared = json!({ "version": 1, "projectId": site.project, "probeId": site.probe });
    let test = json!({
        "_id": Uuid::new_v4(), "status": "Pending", "protocol": "SSH", "address": "192.0.2.5",
        "authMethod": "SshPassword", "username": "ops",
    });
    insert_record(&site.pool, "HostConnectionTest", &shared, test).await?;
    let work = site.ask("/probe/host/work", json!({})).await?;
    assert_eq!(work["collections"], json!([]));
    assert_eq!(work["tests"][0]["address"], "192.0.2.5", "{work}");
    Ok(())
}
