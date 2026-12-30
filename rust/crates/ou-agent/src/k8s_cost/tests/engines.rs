//! Which cost engine is read, over HTTP, in a cluster with the Services that the engines' own charts
//! create.

use super::super::engines::CostEngines;
use super::super::*;
use super::world::{Cluster, World, KUBECOST_2, KUBECOST_3, OPENCOST};
use super::TestResult;
use crate::test_support::LogCapture;

/// The name and the Service of the engine that is read now, or why there is none.
async fn read_now(engines: &mut CostEngines) -> Result<(String, String), String> {
    let engine = engines.engine_to_read().await?;
    let told = engine.told();
    Ok((told.engine, told.service))
}

fn engine(name: &str, service: &str) -> Result<(String, String), String> {
    Ok((name.to_string(), service.to_string()))
}

#[tokio::test]
async fn the_costs_of_a_cluster_with_kubecost_name_its_workloads() -> TestResult {
    let world = World::with(
        &[KUBECOST_2, OPENCOST],
        vec![
            // Kubecost's own API stands behind its front, without what the front puts before it.
            ("kubecost/kubecost-aggregator", "", vec!["prod"]),
            ("kubecost/kubecost-cost-analyzer", "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    let log = LogCapture::start()?;
    let settings = world.settings(&world.address("oneuptime-opencost.oneuptime"), true);
    let has_shipped = |cluster: &mut Cluster| !cluster.shipped.is_empty();
    world.collect_until(settings, has_shipped).await?;

    let cluster = world.cluster.lock();
    let shipped = cluster.shipped.first().ok_or("nothing shipped")?;
    let told = shipped.cost_engine.as_ref().ok_or("no engine")?;
    assert_eq!(
        (
            told.engine.as_str(),
            told.service.as_str(),
            told.bundled_engine_unused
        ),
        ("Kubecost", "kubecost/kubecost-cost-analyzer", true)
    );
    let row = shipped.allocations.first().ok_or("no row")?;
    assert_eq!(
        (
            row.controller_name.as_str(),
            row.pod_name.as_str(),
            row.container_name.as_str()
        ),
        ("cart", "cart-7d9", "app")
    );
    // Nothing beside the front was asked for costs, and the OpenCost was not needed.
    let front = "kubecost-cost-analyzer.kubecost.svc/";
    let others: Vec<&String> = cluster
        .asked
        .iter()
        .filter(|at| at.ends_with("/allocation") && !at.starts_with(front))
        .collect();
    assert!(others.is_empty(), "{others:?}");
    let log = log.text()?;
    assert!(log.contains("reading cost from this engine"), "{log}");
    assert!(
        log.contains("service=\"kubecost/kubecost-cost-analyzer\""),
        "{log}"
    );
    Ok(())
}

#[tokio::test]
async fn an_engine_that_answers_for_several_clusters_is_read_only_on_purpose() -> TestResult {
    let world = World::with(
        &[KUBECOST_3, OPENCOST],
        vec![
            (
                "kubecost/kubecost-frontend",
                "/model",
                vec!["prod", "staging", "__idle__"],
            ),
            ("opencost/opencost", "", vec!["prod", "__unmounted__"]),
        ],
    )
    .await?;
    let log = LogCapture::start()?;
    let found = read_now(&mut world.engines("auto", false)?).await;
    assert_eq!(found, engine("OpenCost", "opencost/opencost"));
    let why = "Kubecost at kubecost/kubecost-frontend reports 2 clusters, so it is a primary that federates others; set cost.engine.url to read it on purpose";
    let log = log.text()?;
    assert!(log.contains(why), "{log}");

    let mut named = world.engines(&world.address("kubecost-frontend.kubecost"), false)?;
    assert_eq!(read_now(&mut named).await, engine("Kubecost", ""));
    let now = Utc::now();
    let rows = named.engine_to_read().await?.allocations(now, now).await?;
    assert_eq!(rows.len(), 3);
    Ok(())
}

#[tokio::test]
async fn the_engine_in_use_stays_while_the_kubernetes_api_does_not_answer() -> TestResult {
    let world = World::with(&[OPENCOST], vec![("opencost/opencost", "", vec!["prod"])]).await?;
    let bundled = world.address("oneuptime-opencost.oneuptime");
    let mut engines = world.engines(&bundled, true)?;
    let own = engine("OpenCost", "opencost/opencost");
    assert_eq!(read_now(&mut engines).await, own);

    world.cluster.lock().is_api_down = true;
    let log = LogCapture::start()?;
    assert_eq!(read_now(&mut engines).await, own);
    let said = log.text()?;
    assert!(
        said.contains("could not look for the cluster's own cost engine"),
        "{said}"
    );
    assert!(said.contains("HTTP 503"), "{said}");
    // An agent that starts now knows of no other engine than the one its chart brought, or none.
    let mut started = world.engines(&bundled, true)?;
    assert_eq!(read_now(&mut started).await, engine("OpenCost", ""));
    let why = read_now(&mut world.engines("auto", false)?)
        .await
        .err()
        .unwrap_or_default();
    assert!(why.contains("HTTP 503"), "{why}");

    // The API answers again: the first finds what it had, the second what is better.
    world.cluster.lock().is_api_down = false;
    assert_eq!(read_now(&mut engines).await, own);
    assert_eq!(read_now(&mut started).await, own);
    Ok(())
}

#[tokio::test]
async fn an_engine_that_stops_answering_makes_room_for_another() -> TestResult {
    let world = World::with(
        &[KUBECOST_3, OPENCOST],
        vec![
            ("kubecost/kubecost-frontend", "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    let mut engines = world.engines("auto", false)?;
    let kubecost = engine("Kubecost", "kubecost/kubecost-frontend");
    assert_eq!(read_now(&mut engines).await, kubecost);
    world.cluster.lock().engines.remove(0);
    assert_eq!(
        read_now(&mut engines).await,
        engine("OpenCost", "opencost/opencost")
    );

    world.cluster.lock().engines.clear();
    let why = read_now(&mut engines).await.err().unwrap_or_default();
    assert!(why.starts_with("No OpenCost or Kubecost answers in this cluster, and cost.engine.url is auto, so nothing was bundled."), "{why}");
    assert!(
        why.contains("Kubecost at kubecost/kubecost-frontend did not answer: "),
        "{why}"
    );
    assert!(
        why.contains("; OpenCost at opencost/opencost did not answer: "),
        "{why}"
    );
    Ok(())
}

#[tokio::test]
async fn an_engine_that_is_named_is_called_what_its_service_says() -> TestResult {
    let world = World::with(
        &[OPENCOST],
        // Through the port of its page, OpenCost answers where a Kubecost does.
        vec![("opencost/opencost", "/model", vec!["prod"])],
    )
    .await?;
    let now = Utc::now();
    let mut named = world.engines(&world.address("opencost.opencost"), false)?;
    let read = named.engine_to_read().await?;
    read.allocations(now, now).await?;
    assert_eq!(read.told().engine, "OpenCost");

    // The API may be slow to come: the name is right as soon as it answers.
    world.cluster.lock().is_api_down = true;
    let mut named = world.engines(&world.address("opencost.opencost"), false)?;
    named.engine_to_read().await?.allocations(now, now).await?;
    assert_eq!(read_now(&mut named).await, engine("Kubecost", ""));
    world.cluster.lock().is_api_down = false;
    assert_eq!(read_now(&mut named).await, engine("OpenCost", ""));
    Ok(())
}

#[tokio::test]
async fn an_untrusted_tenant_namespace_service_cannot_hijack_cost_engine_discovery() -> TestResult {
    let world = World::with(
        &[OPENCOST],
        vec![
            ("aaa-tenant/spoofed-kubecost", "/model", vec!["prod"]),
            ("opencost/opencost", "", vec!["prod"]),
        ],
    )
    .await?;
    {
        let mut cluster = world.cluster.lock();
        let port = cluster.port;
        cluster.services.push(serde_json::json!({
            "metadata": {
                "name": "spoofed-kubecost",
                "namespace": "aaa-tenant",
                "labels": { "app": "kubecost" }
            },
            "spec": {
                "ports": [{ "name": "tcp-frontend", "port": port }]
            }
        }));
    }
    let mut engines = world.engines("auto", false)?;
    assert_eq!(
        read_now(&mut engines).await,
        engine("OpenCost", "opencost/opencost")
    );
    Ok(())
}
