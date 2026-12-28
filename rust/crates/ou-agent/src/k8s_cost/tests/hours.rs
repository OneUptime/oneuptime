//! When the costs of an hour are sent: once the engine has collected all of it.

use super::super::*;
use super::world::{Cluster, World, KUBECOST_3, OPENCOST};
use super::TestResult;
use crate::test_support::LogCapture;
use serde_json::json;

const KUBECOST: &str = "kubecost/kubecost-frontend";

/// How often the engine was asked for the costs of an hour.
fn looks(cluster: &Cluster) -> usize {
    let is_look = |at: &&String| at.ends_with("/allocation");
    cluster.asked.iter().filter(is_look).count()
}

#[tokio::test]
async fn an_hour_waits_until_kubecost_has_collected_all_of_it() -> TestResult {
    let world = World::with(&[KUBECOST_3], vec![(KUBECOST, "/model", vec!["prod"])]).await?;
    // Rows of the whole hour, as it was asked for, with figures of its first twenty minutes.
    world.cluster.lock().minutes = Some(20);
    let log = LogCapture::start()?;
    let mut was_held = false;
    let settings = world.settings("auto", false);
    let health = world
        .collect_until(settings, |cluster| {
            if cluster.minutes.is_some() && looks(cluster) >= 4 {
                was_held = cluster.shipped.is_empty();
                cluster.minutes = None;
            }
            !cluster.shipped.is_empty()
        })
        .await?;
    assert!(was_held);
    let log = log.text()?;
    let why = "the cost engine has not collected all of this hour yet";
    assert!(log.contains(why), "{log}");
    let told = health.snapshot();
    assert!(told.healthy, "{:?}", told.reasons);

    let cluster = world.cluster.lock();
    let shipped = cluster.shipped.first().ok_or("nothing shipped")?;
    let row = shipped.allocations.first().ok_or("no row")?;
    assert_eq!((row.controller_name.as_str(), row.cpu_cost), ("cart", 1.5));
    Ok(())
}

#[tokio::test]
async fn three_hours_after_its_end_an_hour_is_sent_as_it_is() -> TestResult {
    let mut world = World::with(&[KUBECOST_3], vec![(KUBECOST, "/model", vec!["prod"])]).await?;
    world.cluster.lock().minutes = Some(20);
    world
        .more_settings
        .push(("LOOKBACK_WINDOWS", "6".to_string()));
    let settings = world.settings("auto", false);
    // The first look finds the engine, the next ones read three hours and try the fourth.
    world
        .collect_until(settings, |cluster| looks(cluster) >= 9)
        .await?;
    let cluster = world.cluster.lock();
    let mut ends = Vec::new();
    for row in cluster.shipped.iter().flat_map(|sent| &sent.allocations) {
        ends.push(DateTime::parse_from_rfc3339(&row.window_end)?.to_utc());
    }
    assert!(ends.len() >= 3, "{ends:?}");
    let three_hours_ago = Utc::now() - chrono::Duration::hours(3);
    assert!(ends.iter().all(|end| *end <= three_hours_ago), "{ends:?}");
    Ok(())
}

#[tokio::test]
async fn every_hour_since_the_start_is_read_once_the_engine_answers() -> TestResult {
    let engine = ("opencost/opencost", "", vec!["prod"]);
    let mut world = World::with(&[OPENCOST], vec![engine]).await?;
    // Windows of a second in place of an hour, and none from before the start.
    world.more_settings = [
        ("WINDOW_SECONDS", "1"),
        ("ENGINE_SETTLE_SECONDS", "0"),
        ("LOOKBACK_WINDOWS", "0"),
    ]
    .map(|(name, value)| (name, value.to_string()))
    .to_vec();
    let start = Utc::now().timestamp();
    let settings = world.settings("auto", false);
    world
        .collect_until(settings, |cluster| {
            cluster.are_engines_down = Utc::now().timestamp() < start + 4;
            cluster.shipped.len() >= 4
        })
        .await?;
    let cluster = world.cluster.lock();
    let mut hours = Vec::new();
    for sent in &cluster.shipped {
        let row = sent.allocations.first().ok_or("no row")?;
        hours.push(DateTime::parse_from_rfc3339(&row.window_start)?.timestamp());
    }
    // The agent may have started a second later than the test.
    let first = hours.first().copied().ok_or("no hour")?;
    assert!(first == start || first == start + 1, "{hours:?} {start}");
    assert!(
        hours.iter().copied().eq((first..).take(hours.len())),
        "{hours:?}"
    );
    Ok(())
}

#[tokio::test]
async fn idle_costs_are_sent_unless_the_setting_says_no() -> TestResult {
    for (installed, engine) in [
        (OPENCOST, ("opencost/opencost", "", vec!["prod"])),
        (KUBECOST_3, (KUBECOST, "/model", vec!["prod"])),
    ] {
        for is_wanted in [true, false] {
            let mut world = World::with(&[installed], vec![engine.clone()]).await?;
            world.cluster.lock().has_idle = true;
            if !is_wanted {
                world
                    .more_settings
                    .push(("INCLUDE_IDLE", "false".to_string()));
            }
            let settings = world.settings("auto", false);
            world
                .collect_until(settings, |cluster| !cluster.shipped.is_empty())
                .await?;
            let cluster = world.cluster.lock();
            let sent = cluster.shipped.first().ok_or("nothing shipped")?;
            let mut costs = Vec::new();
            for row in &sent.allocations {
                costs.push((row.namespace.as_str(), row.cpu_cost));
            }
            costs.sort_by_key(|(namespace, _)| *namespace);
            let expected = [(IDLE, 4.0), ("shop", 1.5)];
            let expected = if is_wanted {
                &expected[..]
            } else {
                &expected[1..]
            };
            assert_eq!(costs, expected, "{installed}");
        }
    }
    Ok(())
}

#[tokio::test]
async fn an_hour_without_costs_waits_for_what_kubecost_says_of_this_cluster() -> TestResult {
    let world = World::with(
        &[KUBECOST_3, OPENCOST],
        vec![
            (KUBECOST, "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    let end = floor_to_window_ms(Utc::now().timestamp_millis(), 3600);
    let end = DateTime::from_timestamp_millis(end).ok_or("no time")?;
    let early = end - chrono::Duration::minutes(40);
    let mut engines = world.engines("auto", false)?;
    let kubecost = engines.engine_to_read().await?;
    for (prod, staging, is_sent) in [(early, end, false), (end, early, true)] {
        let clusters = json!([
            { "id": "staging", "lastCollectedTime": staging },
            { "id": "prod", "lastCollectedTime": prod }
        ]);
        // Without the days that it is asked about, Kubecost does not answer.
        let path = "/clusters/status?window=2d";
        world.cluster.lock().answers.insert(path, clusters);
        assert_eq!(kubecost.has_collected(&[], end).await, is_sent, "{prod}");
    }
    // One that does not say leaves the hour empty.
    world.cluster.lock().answers.clear();
    assert!(kubecost.has_collected(&[], end).await);

    // An OpenCost works out an hour when it is asked for it.
    world.cluster.lock().asked.clear();
    let mut named = world.engines(&world.address("opencost.opencost"), false)?;
    let opencost = named.engine_to_read().await?;
    assert!(opencost.has_collected(&[], end).await);
    assert_eq!(world.cluster.lock().asked, Vec::<String>::new());
    Ok(())
}
