//! Hours that are read again once Kubecost knows the cloud's bill, over HTTP: from the start of the
//! agent to what OneUptime has of them.

use super::super::corrections::{Corrections, SentHour};
use super::super::*;
use super::world::{Cluster, Failure, World, KUBECOST_3};
use super::TestResult;
use crate::test_support::LogCapture;
use serde_json::json;
use std::collections::BTreeSet;

const KUBECOST: &str = "kubecost/kubecost-frontend";

/// A cluster on AWS with a Kubecost 3, whose rows name these clusters.
async fn on_aws(clusters: Vec<&'static str>, reads_bill: bool) -> Result<World, Failure> {
    let mut world = World::with(&[KUBECOST_3], vec![(KUBECOST, "/model", clusters)]).await?;
    let bill = json!({
        "active": reads_bill,
        "provider": "AWS",
        "connectionStatus": "Connection Successful"
    });
    world.cluster.lock().answers.extend([
        (
            "/clusters/status?window=2d",
            json!([{ "id": "prod", "provider": "AWS" }]),
        ),
        ("/cloudCost/status", json!([bill])),
    ]);
    // What OneUptime does not take is sent again at the next look, and not before.
    world
        .more_settings
        .push(("EXPORT_MAX_RETRIES", "0".to_string()));
    Ok(world)
}

/// The starts of the hours that were corrected, in the order in which OneUptime took them.
fn corrected(cluster: &Cluster) -> Vec<String> {
    let corrections = cluster.shipped.iter();
    let corrections = corrections.filter(|sent| sent.correction == Some(true));
    let hours = corrections.filter_map(|sent| Some(sent.allocations.first()?.window_start.clone()));
    hours.collect()
}

#[tokio::test]
async fn after_a_start_the_hours_of_the_last_four_days_are_corrected() -> TestResult {
    // The pod ran on two nodes: its container has two rows.
    let world = on_aws(vec!["prod", "prod"], true).await?;
    // OneUptime is away for the first three looks.
    world.cluster.lock().corrections_to_refuse = 3;
    let log = LogCapture::start()?;
    let settings = world.settings("auto", false);
    let health = world
        .collect_until(settings, |cluster| corrected(cluster).len() >= 60)
        .await?;

    let cluster = world.cluster.lock();
    let hours = corrected(&cluster);
    assert!(hours.len() >= 60, "{hours:?}");
    let distinct: BTreeSet<&String> = hours.iter().collect();
    assert_eq!(distinct.len(), hours.len(), "{hours:?}");
    for hour in &hours {
        let age = Utc::now() - DateTime::parse_from_rfc3339(hour)?.to_utc();
        assert!((37..=97).contains(&age.num_hours()), "{hour}: {age}");
    }
    // The hour that OneUptime did not take stayed the first one.
    let first = hours.first().ok_or("nothing corrected")?;
    assert_eq!(cluster.refused, vec![first.clone(); 3]);

    let costs = |sent: &KubernetesCostIngestPayload| {
        let rows = sent.allocations.iter();
        rows.map(|row| (row.pod_name.clone(), row.cpu_cost))
            .collect::<Vec<_>>()
    };
    let (sent, corrections) = cluster.shipped.split_first().ok_or("nothing shipped")?;
    let part = ("cart-7d9".to_string(), 1.5);
    assert_eq!((sent.correction, costs(sent)), (None, vec![part; 2]));
    for correction in corrections {
        assert_eq!(costs(correction), [("cart-7d9".to_string(), 3.0)]);
        let told = correction.cost_engine.as_ref().ok_or("no engine")?;
        assert_eq!(told.pricing_source, "billing-integration");
    }

    let told = health.snapshot();
    assert!(told.healthy, "{:?}", told.reasons);
    let told = told.cost_corrections.ok_or("no word of corrections")?;
    assert_eq!(told.windows_corrected, u64::try_from(hours.len())?);
    assert_eq!(told.last_correction_error, None);
    let log = log.text()?;
    let why = "could not correct an hour's costs; trying again at the next look";
    assert!(log.contains(why), "{log}");
    Ok(())
}

#[tokio::test]
async fn a_kubecost_that_reads_no_bill_is_not_asked_again() -> TestResult {
    let world = on_aws(vec!["prod"], false).await?;
    let mut checks = 0;
    let settings = world.settings("auto", false);
    let health = world
        .collect_until(settings, |cluster| {
            // Some more looks after the hour was sent.
            checks += usize::from(!cluster.shipped.is_empty());
            checks > 10
        })
        .await?;
    let cluster = world.cluster.lock();
    assert_eq!(corrected(&cluster), Vec::<String>::new());
    let asked = cluster.asked.iter();
    let asked = asked.filter(|at| at.ends_with("/allocation"));
    // To find the engine, and for the hour that had just ended.
    assert_eq!(asked.count(), 2);
    assert!(health.snapshot().cost_corrections.is_none());
    Ok(())
}

#[tokio::test]
async fn an_answer_that_does_not_hold_the_hour_corrects_nothing() -> TestResult {
    let world = on_aws(vec!["prod"], true).await?;
    let mut engines = world.engines("auto", false)?;
    let engine = engines.engine_to_read().await?;
    let time = Utc::now();
    engine.allocations(time, time).await?;
    let told = engine.told();
    let shipper = CostShipper::new(
        &world.url,
        "prod",
        "USD",
        "token",
        100,
        0,
        world.http.clone(),
    );
    let (_running, shutdown) = watch::channel(false);
    let now = time.timestamp_millis();
    let end = floor_to_window_ms(now, 3600) - 40 * HOUR_MS;
    let url = engine.client.base_url.clone();
    let hour = SentHour::new(&url, end - HOUR_MS, end, "sent".to_string());

    let part = Some(20);
    for (clusters, minutes, are_engines_down, readings, error) in [
        (vec![], None, false, 12, None),
        (vec!["prod"], part, false, 12, None),
        (vec!["staging"], None, false, 12, None),
        (vec!["prod", "staging"], None, false, 12, None),
        // The other hours do not wait for an answer each.
        (
            vec!["prod"],
            None,
            true,
            1,
            Some("the cost engine did not answer"),
        ),
    ] {
        let case = format!("{clusters:?} {minutes:?}");
        {
            let mut cluster = world.cluster.lock();
            cluster.engines = vec![(KUBECOST, "/model", clusters)];
            cluster.minutes = minutes;
            cluster.are_engines_down = are_engines_down;
            cluster.asked.clear();
        }
        let mut corrections = Corrections::default();
        corrections.keep(hour.clone(), true, now);
        corrections
            .read_due(engine, &told, &shipper, &shutdown, now)
            .await;
        let health = corrections.health().ok_or("no hour is kept")?;
        assert_eq!(health.windows_corrected, 0, "{case}");
        let said = health.last_correction_error.unwrap_or_default();
        assert!(said.contains(error.unwrap_or_default()), "{case}: {said}");
        assert_eq!(said.is_empty(), error.is_none(), "{case}: {said}");
        let cluster = world.cluster.lock();
        assert!(cluster.shipped.is_empty(), "{case}");
        assert_eq!(cluster.asked.len(), readings, "{case}");
    }
    Ok(())
}

#[tokio::test]
async fn an_hour_waits_while_its_engine_is_not_the_one_that_is_read() -> TestResult {
    let world = on_aws(vec!["prod"], true).await?;
    let mut engines = world.engines("auto", false)?;
    let engine = engines.engine_to_read().await?;
    let time = Utc::now();
    engine.allocations(time, time).await?;
    let told = engine.told();
    let shipper = CostShipper::new(
        &world.url,
        "prod",
        "USD",
        "token",
        100,
        0,
        world.http.clone(),
    );
    let (_running, shutdown) = watch::channel(false);
    let now = time.timestamp_millis();
    let end = floor_to_window_ms(now, 3600) - 40 * HOUR_MS;
    let other = "http://kubecost.example.com:9090";
    let hour = SentHour::new(other, end - HOUR_MS, end, "sent".to_string());
    let mut corrections = Corrections::default();
    corrections.keep(hour, true, now);
    let kept = corrections.health().map(|told| told.windows_to_read_again);
    corrections
        .read_due(engine, &told, &shipper, &shutdown, now)
        .await;
    let health = corrections.health().ok_or("no hour is kept")?;
    assert_eq!(Some(health.windows_to_read_again), kept);
    let why = health.last_correction_error.unwrap_or_default();
    assert!(why.contains("not the one that is read now"), "{why}");
    assert!(world.cluster.lock().shipped.is_empty());
    Ok(())
}
