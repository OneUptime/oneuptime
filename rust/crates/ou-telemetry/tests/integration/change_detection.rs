//! A deploy that only telemetry shows is a change event of its project, stored with the batch
//! that shows it first (Node's `TelemetryChangeDetector.observeResource`).

use super::key_resources::{requests, text};
use super::service_facts::{post, resource};
use super::service_resolution::{harness, Harness};
use ou_db_ch::IngestBuffer;
use serde_json::{json, Value};

type TestResult<T = ()> = Result<T, Box<dyn std::error::Error>>;

/// One span of a resource that says `attributes`.
async fn send_span(h: &Harness, attributes: &Value) -> TestResult {
    let [_, (path, _, body), ..] = requests(Some(attributes));
    post(h, path, "application/json", serde_json::to_vec(&body)?).await
}

/// The change events stored so far.
async fn recorded(h: &Harness) -> TestResult<Vec<Value>> {
    h.wal.flush_all_to_wal().await?;
    let mut events = Vec::new();
    for record in h.wal.wal().read_pending().await? {
        if record.table != "ChangeEventV1" {
            continue;
        }
        for line in record.payload.split(|byte| *byte == b'\n') {
            if !line.is_empty() {
                events.push(serde_json::from_slice(line)?);
            }
        }
    }
    Ok(events)
}

#[tokio::test]
async fn a_new_service_version_is_a_deployment_of_the_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    for version in ["1.0.0", "1.0.0", "2.0.0", "2.0.0"] {
        send_span(&h, &resource("shop", &[("service.version", version)])).await?;
    }
    let service_id: String =
        sqlx::query_scalar(r#"SELECT "_id"::text FROM "Service" WHERE "projectId" = $1::uuid"#)
            .bind(&h.project_id)
            .fetch_one(&h.pool)
            .await?;
    let events = recorded(&h).await?;
    assert_eq!(events.len(), 1, "{events:?}");
    let event = &events[0];
    assert_eq!(event["projectId"], h.project_id);
    assert_eq!(event["primaryEntityId"], service_id);
    assert_eq!(event["primaryEntityType"], "OpenTelemetry");
    assert_eq!(event["eventType"], "deployment");
    assert_eq!(event["title"], "Deployed shop 2.0.0");
    assert_eq!(
        event["attributes"],
        json!({
            "oneuptime.change.source": "service-version",
            "oneuptime.change.previous_version": "1.0.0",
            "service.version": "2.0.0"
        })
    );
    Ok(())
}

#[tokio::test]
async fn a_new_replica_set_is_a_rollout_of_its_cluster_or_of_its_service() -> TestResult {
    let h = ou_testkit::or_skip!(harness().await?);
    let pod = |replica_set: &str| {
        vec![
            text("k8s.cluster.name", "eu-1"),
            text("k8s.namespace.name", "prod"),
            text("k8s.deployment.name", "shop"),
            text("k8s.replicaset.name", replica_set),
        ]
    };
    send_span(&h, &json!(pod("shop-7d9f"))).await?;
    assert_eq!(recorded(&h).await?, Vec::<Value>::new());
    send_span(&h, &json!(pod("shop-5c4b"))).await?;
    let mut of_the_service = pod("shop-6e8a");
    of_the_service.push(text("service.name", "shop"));
    send_span(&h, &json!(of_the_service)).await?;

    let cluster_id: String = sqlx::query_scalar(
        r#"SELECT "_id"::text FROM "KubernetesCluster" WHERE "projectId" = $1::uuid"#,
    )
    .bind(&h.project_id)
    .fetch_one(&h.pool)
    .await?;
    let events = recorded(&h).await?;
    assert_eq!(events.len(), 2, "{events:?}");
    for (event, previous, replica_set) in [
        (&events[0], "shop-7d9f", "shop-5c4b"),
        (&events[1], "shop-5c4b", "shop-6e8a"),
    ] {
        assert_eq!(event["title"], "Rolled out prod/shop");
        assert_eq!(
            event["attributes"],
            json!({
                "oneuptime.change.source": "kubernetes",
                "oneuptime.change.previous_replicaset": previous,
                "oneuptime.kubernetes.cluster.id": cluster_id,
                "k8s.cluster.name": "eu-1",
                "k8s.namespace.name": "prod",
                "k8s.deployment.name": "shop",
                "k8s.replicaset.name": replica_set
            })
        );
    }
    assert!(events[0].get("primaryEntityId").is_none());
    assert_eq!(events[1]["primaryEntityType"], "OpenTelemetry");
    Ok(())
}
