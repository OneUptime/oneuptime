//! Polls of network devices by a probe that cannot send pings (#17751). Such a probe connects to
//! port 80 of the device instead, or, before 18.8.0, reports that it could not ping. Unless the
//! SNMP walk was tried as well, silence says nothing of a device that never answered there.

use super::*;
use chrono::Duration as ChronoDuration;
use ou_cache::CacheBackend;
use ou_monitor::evaluator::LEFT_FOR_NEXT_CHECK;
use ou_monitor::network_device_stale::run_stale_poll_sweep;
use ou_monitor::receiving_coverage::ReceivingCoverage;

/// How the ping of a poll ended.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pinged {
    /// The probe connected to port 80, and the device took or refused it.
    Answered,
    Silent,
    /// The probe of an older release said that it could not ping.
    NotSent,
    /// The probe can ping, and the device did not answer.
    Lost,
}
use Pinged::{Answered, Lost, NotSent, Silent};

const NOT_USABLE: &str =
    "ICMP ping is not usable on this probe: ping: socket: Operation not permitted";

impl Pinged {
    /// What the probe reports of it.
    fn reported(self) -> Value {
        let mut ping = json!({ "isOnline": false, "avgRttMs": null, "packetLossPercent": 100 });
        let cause = match self {
            Answered => "",
            Silent => "connect ETIMEDOUT 10.20.0.1:80",
            Lost => "No ICMP echo reply from 10.20.0.1 (2 sent)",
            NotSent => {
                ping["packetLossPercent"] = Value::Null;
                NOT_USABLE
            }
        };
        ping["failureCause"] = json!(cause);
        if self == Answered {
            // As an older release has it: the time of the connection, and that it was made.
            ping["isOnline"] = json!(true);
            ping["avgRttMs"] = json!(4.5);
            ping["packetLossPercent"] = json!(0);
        }
        if matches!(self, Answered | Silent) {
            ping["pingFallback"] = json!({
                "port": 80, "cause": "no-icmp-on-probe", "reason": "It has no CAP_NET_RAW.",
            });
        }
        ping
    }
}

/// The filter of a device that is down.
fn down() -> Value {
    json!({ "checkOn": "SNMP Device Is Online", "filterType": "False" })
}

impl Network {
    /// The same project, with a cache beside it.
    fn with_cache(mut self) -> Self {
        let cache = Arc::new(LocalCacheBackend::new(100));
        self.evaluator = self.evaluator.with_cache(cache);
        self
    }

    /// The probe reports `report` of `device`, now.
    async fn heard(&self, device: Uuid, mut report: Value) -> TestResult {
        report["networkDeviceId"] = json!(device);
        let (pool, clickhouse) = (&self.pool, Some(&self.clickhouse));
        let (evaluator, now) = (&self.evaluator, Utc::now());
        process_network_device_poll(pool, clickhouse, evaluator, self.probe, report, now).await?;
        Ok(())
    }

    /// Whether `device` is reachable, whether its last verdict has a time, and whether it is known
    /// that a poll of it came.
    async fn shown(&self, device: Uuid) -> Result<(Option<bool>, bool, bool), sqlx::Error> {
        sqlx::query_as(
            r#"SELECT "isReachable", "lastPolledAt" IS NOT NULL, "lastPollReceivedAt" IS NOT NULL
               FROM "NetworkDevice" WHERE "_id" = $1"#,
        )
        .bind(device)
        .fetch_one(&self.pool)
        .await
    }

    /// A monitor that watches whether each device is up, in a step of this id for each.
    async fn watches(&self, steps: &[(Uuid, &str)]) -> Result<Uuid, TestError> {
        let mut all = Vec::new();
        for (device, step) in steps {
            let config = json!({ "networkDeviceId": device, "oids": [] });
            let config = Some(("networkDeviceMonitor", config));
            let mut one = single_criteria_steps(step, step, &self.seeded, json!([down()]), config);
            let step = one.pointer_mut("/value/monitorStepsInstanceArray/0");
            all.push(step.ok_or("no step")?.take());
        }
        let online = self.seeded.online_status_id;
        let steps = json!({ "defaultMonitorStatusId": online, "monitorStepsInstanceArray": all });
        let steps = json!({ "_type": "MonitorSteps", "value": steps });
        self.monitor(steps).await
    }

    /// How many incidents are open.
    async fn open_now(&self) -> Result<i64, sqlx::Error> {
        sqlx::query_scalar(
            r#"SELECT count(*) FROM "Incident" i
               JOIN "IncidentState" s ON s."_id" = i."currentIncidentStateId"
               WHERE NOT s."isResolvedState""#,
        )
        .fetch_one(&self.pool)
        .await
    }

    /// Runs the job that looks for devices no poll of has come. `told` is what it told before.
    async fn looks_for_silent(&self, told: &dyn CacheBackend) -> Result<usize, TestError> {
        let coverage = ReceivingCoverage::new(self.pool.clone());
        let (pool, evaluator, now) = (&self.pool, &self.evaluator, Utc::now());
        let swept = run_stale_poll_sweep(pool, evaluator, &coverage, Some(told), now, 60);
        Ok(swept.await?.monitors_evaluated)
    }

    /// The last poll of `device` came an hour ago.
    async fn heard_an_hour_ago(&self, device: Uuid) -> TestResult {
        sqlx::query(
            r#"UPDATE "NetworkDevice" SET "lastPolledAt" = now() - interval '1 hour',
                      "lastPollReceivedAt" = now() - interval '1 hour'
               WHERE "_id" = $1"#,
        )
        .bind(device)
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// What was queued to be said of whether a probe can check a monitor, which is taken off.
    async fn said(&self) -> Result<Vec<Value>, sqlx::Error> {
        sqlx::query_scalar(
            r#"DELETE FROM "ou_jobs"
               WHERE "payload"->>'jobName' = 'Monitor:SayWhetherAProbeCanCheck'
               RETURNING "payload"->'data'"#,
        )
        .fetch_all(&self.pool)
        .await
    }
}

#[tokio::test]
async fn a_device_that_nobody_pinged_is_not_offline() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let network = network.with_cache();
    let told = LocalCacheBackend::new(100);
    for (ping, shown, opened) in [
        (Silent, (None, false, true), 0),
        (NotSent, (None, false, true), 0),
        (Answered, (Some(true), true, true), 0),
        (Lost, (Some(false), true, true), 1),
    ] {
        let device = network.device().await?;
        let monitor = network.watched_for(device, down()).await?;
        network.heard(device, pinged(&ping.reported())).await?;
        assert_eq!(network.shown(device).await?, shown, "{ping:?}");
        let sql =
            r#"UPDATE "NetworkDevice" SET "createdAt" = now() - interval '1 day' WHERE "_id" = $1"#;
        sqlx::query(sql).bind(device).execute(&network.pool).await?;
        let sql = r#"UPDATE "Monitor" SET "createdAt" = now() - interval '1 day' WHERE "_id" = $1"#;
        sqlx::query(sql)
            .bind(monitor)
            .execute(&network.pool)
            .await?;
        // Its polls come, so it is not taken for a device that nobody polls any more.
        assert_eq!(network.looks_for_silent(&told).await?, 0, "{ping:?}");
        assert_eq!(network.opened(monitor).await?.len(), opened, "{ping:?}");
        let has_figures = !network.ping_metrics(device).await?.is_empty();
        assert_eq!(has_figures, ping == Lost, "{ping:?}");
        if matches!(ping, Silent | NotSent) {
            let cause = &ping.reported()["failureCause"];
            assert_eq!(json!(network.logged_cause(monitor).await?), *cause);
            // One whose polls stop is.
            network.heard_an_hour_ago(device).await?;
            assert_eq!(network.looks_for_silent(&told).await?, 1, "{ping:?}");
            assert_eq!(network.opened(monitor).await?.len(), 1, "{ping:?}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn a_device_that_answered_a_connection_and_falls_silent_is_offline() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let network = network.with_cache();
    let device = network.device().await?;
    let monitor = network.watched_for(device, down()).await?;
    for (ping, is_reachable, open) in [
        (Silent, None, 0),
        (Answered, Some(true), 0),
        (Silent, Some(false), 1),
        (Silent, Some(false), 1),
        (Answered, Some(true), 0),
        // The host is another one now.
        (Silent, Some(true), 0),
    ] {
        if open == 0 && is_reachable == Some(true) && ping == Silent {
            let sql = r#"UPDATE "NetworkDevice" SET "hostname" = '10.20.0.2' WHERE "_id" = $1"#;
            sqlx::query(sql).bind(device).execute(&network.pool).await?;
        }
        network.heard(device, pinged(&ping.reported())).await?;
        assert_eq!(network.shown(device).await?.0, is_reachable, "{ping:?}");
        assert_eq!(network.open_now().await?, open, "{ping:?}");
    }
    assert_eq!(network.opened(monitor).await?.len(), 1);
    Ok(())
}

/// Issue #18715: a connection that is made in place of a ping says whether the device answers.
/// How long the round trip of a ping takes and how many are lost, it does not say.
#[tokio::test]
async fn a_connection_in_place_of_a_ping_has_no_round_trip_and_no_loss() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let network = network.with_cache();
    let device = network.device().await?;
    let mut watching = Vec::new();
    for (check_on, filter_type, value, incidents) in [
        ("Device Is Reachable (ICMP)", "False", Value::Null, 1),
        ("ICMP Response Time (in ms)", "Greater Than", json!(1), 0),
        ("ICMP Packet Loss (in %)", "Less Than", json!(1), 0),
        ("ICMP Packet Loss (in %)", "Greater Than", json!(50), 0),
    ] {
        let filter = json!({ "checkOn": check_on, "filterType": filter_type, "value": value });
        let monitor = network.watched_for(device, filter.clone()).await?;
        watching.push((monitor, filter, incidents));
    }
    // It answers, then falls silent: to a probe of an older release and to one of this.
    for ping in [Answered, Silent] {
        let mut without_figures = ping.reported();
        without_figures["avgRttMs"] = Value::Null;
        without_figures["packetLossPercent"] = Value::Null;
        for report in [ping.reported(), without_figures] {
            network.heard(device, pinged(&report)).await?;
            let is_reachable = network.shown(device).await?.0;
            assert_eq!(is_reachable, Some(ping == Answered), "{report}");
        }
    }
    let charted = network.ping_metrics(device).await?;
    assert!(charted.is_empty(), "{charted:?}");
    for (monitor, filter, incidents) in watching {
        let opened = network.opened(monitor).await?;
        assert_eq!(opened.len(), incidents, "{filter}: {opened:?}");
        for (_, cause) in opened {
            assert!(cause.contains("ICMP Reachability: Unreachable"), "{cause}");
            assert!(!cause.contains("Packet Loss"), "{cause}");
        }
        let recorded = network.ping_metrics(monitor).await?;
        let names: Vec<&str> = recorded.iter().map(|(name, _)| name.as_str()).collect();
        assert_eq!(names, ["reachable"; 4], "{filter}");
    }
    Ok(())
}

/// A walk asks the device too: what it hears is judged, and nothing of a ping that nobody sent.
#[tokio::test]
async fn a_walk_says_whether_a_device_that_nobody_pinged_is_up() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let not_reachable = json!({ "checkOn": "Device Is Reachable (ICMP)", "filterType": "False" });
    for ping in [Silent, NotSent, Lost] {
        for (poll, is_up) in [
            ("SNMP answers, ping does not", true),
            ("neither SNMP nor ping answers", false),
        ] {
            let at = format!("{ping:?}, {poll}");
            let device = network.device().await?;
            let of_device = network.watched_for(device, down()).await?;
            let of_ping = network.watched_for(device, not_reachable.clone()).await?;
            let mut report = network.node["polls"][poll].clone();
            report["pingResponse"] = ping.reported();
            network.heard(device, report).await?;
            assert_eq!(network.shown(device).await?.0, Some(is_up), "{at}");
            let opened = network.opened(of_device).await?;
            assert_eq!(opened.len(), usize::from(!is_up), "{at}");
            for (_, cause) in opened {
                assert!(cause.contains("timed out"), "{at}: {cause}");
                assert_eq!(cause.contains("ICMP"), ping == Lost, "{at}: {cause}");
            }
            let opened = network.opened(of_ping).await?.len();
            assert_eq!(opened, usize::from(ping == Lost), "{at}");
            let lost = network.ping_metrics(device).await?;
            assert_eq!(lost.is_empty(), ping != Lost, "{at}: {lost:?}");
        }
    }
    Ok(())
}

/// A server that is killed leaves the next one what it has copied (#18722).
#[tokio::test]
async fn the_next_server_knows_which_devices_answered_a_connection() -> TestResult {
    let Some(mut network) = Network::open().await? else {
        return Ok(());
    };
    let copied = Arc::new(LocalCacheBackend::new(100).with_a_copy_of(LEFT_FOR_NEXT_CHECK));
    network.evaluator = network.evaluator.with_cache(copied.clone());
    let device = network.device().await?;
    network.watched_for(device, down()).await?;
    network.heard(device, pinged(&Answered.reported())).await?;

    let next = LocalCacheBackend::new(100);
    next.take_back(copied.changed());
    network.evaluator = network.evaluator.with_cache(Arc::new(next));
    network.heard(device, pinged(&Silent.reported())).await?;
    assert_eq!(network.shown(device).await?.0, Some(false));
    assert_eq!(network.open_now().await?, 1);
    Ok(())
}

/// The owners of a monitor hear that no probe can check it after a quarter of an hour, and are told
/// again once each of its devices is heard of.
#[tokio::test]
async fn owners_hear_that_a_device_goes_unchecked() -> TestResult {
    let Some(network) = Network::open().await? else {
        return Ok(());
    };
    let network = network.with_cache();
    let (router, switch) = (network.device().await?, network.device().await?);
    let steps = [(router, "router"), (switch, "switch")];
    let monitor = network.watches(&steps).await?;
    let started = Utc::now();
    let check = |minute: i64, step: &'static str, is_online: Option<bool>| {
        let check = json!({
            "monitorId": monitor, "projectId": network.seeded.project_id,
            "probeId": network.probe, "monitorStepId": step, "isOnline": is_online,
            "pingFallback": { "cause": "no-icmp-on-probe", "reason": NOT_USABLE },
            "failureCause": NOT_USABLE,
        });
        let (evaluator, now) = (
            &network.evaluator,
            started + ChronoDuration::minutes(minute),
        );
        async move { evaluator.evaluate_network_device(&check, now).await }
    };
    let says = |reason: Option<&'static str>| {
        let sql = r#"UPDATE "Monitor" SET "noProbeCanCheckReason" = $2 WHERE "_id" = $1"#;
        sqlx::query(sql)
            .bind(monitor)
            .bind(reason)
            .execute(&network.pool)
    };
    for minute in [0, 5, 10, 15] {
        check(minute, "router", Some(true)).await?;
        check(minute, "switch", None).await?;
        let expected = json!({ "monitorIds": [monitor], "reason": NOT_USABLE });
        let expected = if minute == 15 { vec![expected] } else { vec![] };
        assert_eq!(network.said().await?, expected, "minute {minute}");
    }
    says(Some(NOT_USABLE)).await?;
    check(20, "router", Some(true)).await?;
    assert!(
        network.said().await?.is_empty(),
        "the switch goes unchecked"
    );
    check(20, "switch", Some(true)).await?;
    assert_eq!(network.said().await?, [json!({ "monitorIds": [monitor] })]);
    says(None).await?;
    // The next silence is a new one.
    check(25, "switch", None).await?;
    assert!(network.said().await?.is_empty());
    assert!(network.opened(monitor).await?.is_empty());
    Ok(())
}
