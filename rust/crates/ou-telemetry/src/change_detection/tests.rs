//! Which reports are deploys, rollouts and rollbacks, and that several servers tell of each
//! once.

use super::*;
use ou_cache::{LocalCacheBackend, ValkeyCacheBackend};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const PROJECT: &str = "11111111-1111-4111-8111-111111111111";
const SHOP: (&str, &str) = ("22222222-2222-4222-8222-222222222222", "shop");

/// A server without Valkey.
fn server() -> ChangeDetector {
    ChangeDetector::new(Arc::new(LocalCacheBackend::new(10)))
}

/// `seconds` after the start of an hour.
fn at(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_800_000_000 + seconds, 0).unwrap_or_default()
}

fn attributes(pairs: &[(&str, &str)]) -> Vec<KeyValue> {
    pairs
        .iter()
        .map(|(key, value)| KeyValue {
            key: (*key).to_string(),
            value: AnyValue::String((*value).to_string()),
        })
        .collect()
}

async fn changes(
    server: &ChangeDetector,
    service: Option<(&str, &str)>,
    said: &[(&str, &str)],
    seconds: i64,
) -> Vec<ParsedChangeEventEntry> {
    server
        .changes(&Sighting {
            project_id: PROJECT,
            attributes: &attributes(said),
            service,
            kubernetes_cluster_id: None,
            at: at(seconds),
        })
        .await
}

/// The titles of what shop's reports of `version` say `seconds` in.
async fn shop(server: &ChangeDetector, version: &str, seconds: i64) -> Vec<String> {
    changes(server, Some(SHOP), &[("service.version", version)], seconds)
        .await
        .into_iter()
        .map(|change| change.title)
        .collect()
}

#[tokio::test]
async fn a_service_that_reports_another_version_was_deployed() {
    let server = server();
    let said = |version| {
        [
            ("service.version", version),
            ("deployment.environment.name", "prod"),
            ("vcs.ref.head.revision", "4f2a9c1"),
            ("vcs.ref.head.name", ""),
        ]
    };
    assert_eq!(changes(&server, Some(SHOP), &said("1.0.0"), 0).await, []);
    assert_eq!(changes(&server, Some(SHOP), &said("1.0.0"), 90).await, []);
    let deployed = ParsedChangeEventEntry {
        time: Some(at(100)),
        event_type: "deployment".to_string(),
        title: "Deployed shop 2.0.0".to_string(),
        description: "shop started reporting service.version 2.0.0 in prod; it reported 1.0.0 before. OneUptime recorded this from the service's telemetry.".to_string(),
        attributes: [
            ("oneuptime.change.source", "service-version"),
            ("service.version", "2.0.0"),
            ("oneuptime.change.previous_version", "1.0.0"),
            ("deployment.environment.name", "prod"),
            ("vcs.ref.head.revision", "4f2a9c1"),
        ]
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .into(),
    };
    assert_eq!(
        changes(&server, Some(SHOP), &said("2.0.0"), 100).await,
        [deployed]
    );
    assert_eq!(changes(&server, Some(SHOP), &said("2.0.0"), 200).await, []);
}

#[tokio::test]
async fn a_version_that_tells_no_deploy_from_the_next_and_another_environment_are_no_deploy() {
    let server = server();
    assert_eq!(shop(&server, "1.0.0", 0).await, [""; 0]);
    for version in ["latest", " Unknown ", "0.0.0", "", &"1".repeat(201)] {
        assert_eq!(shop(&server, version, 100).await, [""; 0], "{version}");
    }
    let staging = |version| {
        [
            ("service.version", version),
            ("deployment.environment", "staging"),
        ]
    };
    assert_eq!(
        changes(&server, Some(SHOP), &staging("2.0.0"), 100).await,
        []
    );
    let deployed = changes(&server, Some(SHOP), &staging("2.1.0"), 200).await;
    assert_eq!(deployed.len(), 1);
    assert!(deployed[0]
        .description
        .contains(" in staging; it reported 2.0.0 before"));
    // A RUM app or a host is no service.
    let version = [("service.version", "1.0.0")];
    assert_eq!(changes(&server, None, &version, 300).await, []);
    let version = [("service.version", "1.1.0")];
    assert_eq!(changes(&server, None, &version, 400).await, []);
}

#[tokio::test]
async fn an_old_version_is_a_rollback_only_once_the_new_one_is_silent() {
    let server = server();
    assert_eq!(shop(&server, "1.0.0", 0).await, [""; 0]);
    assert_eq!(shop(&server, "2.0.0", 60).await, ["Deployed shop 2.0.0"]);
    // Pods of both side by side, for half an hour.
    for minute in 2..30 {
        assert_eq!(shop(&server, "1.0.0", minute * 60).await, [""; 0]);
        assert_eq!(shop(&server, "2.0.0", minute * 60).await, [""; 0]);
    }
    // The new one reported last in the 29th minute: five minutes on, three reports count.
    for seconds in [30 * 60, 33 * 60, 34 * 60, 34 * 60 + 1] {
        assert_eq!(shop(&server, "1.0.0", seconds).await, [""; 0]);
    }
    let said = [("service.version", "1.0.0")];
    let back = changes(&server, Some(SHOP), &said, 34 * 60 + 2).await;
    assert_eq!(back.len(), 1);
    assert_eq!(back[0].event_type, "rollback");
    assert_eq!(back[0].title, "Rolled back shop to 1.0.0");
    assert_eq!(back[0].attributes["oneuptime.change.is_rollback"], "true");
    assert_eq!(
        back[0].attributes["oneuptime.change.previous_version"],
        "2.0.0"
    );
}

#[tokio::test]
async fn a_new_replica_set_is_a_rollout_of_its_deployment() {
    let server = server();
    let pod = |replica_set| {
        [
            ("k8s.cluster.name", "eu-1"),
            ("k8s.namespace.name", "prod"),
            ("k8s.deployment.name", "Shop"),
            ("k8s.replicaset.name", replica_set),
        ]
    };
    assert_eq!(changes(&server, Some(SHOP), &pod("shop-7d9f"), 0).await, []);
    let rolled_out = ParsedChangeEventEntry {
        time: Some(at(100)),
        event_type: "deployment".to_string(),
        title: "Rolled out prod/Shop".to_string(),
        description: "Kubernetes deployment prod/Shop in cluster eu-1 started a new ReplicaSet, shop-5c4b; its pods ran shop-7d9f before. A new ReplicaSet means a new pod template: a new image, a changed environment variable or config reference, or a restart. OneUptime recorded this from the cluster's telemetry.".to_string(),
        attributes: [
            ("oneuptime.change.source", "kubernetes"),
            ("k8s.cluster.name", "eu-1"),
            ("k8s.namespace.name", "prod"),
            ("k8s.deployment.name", "Shop"),
            ("k8s.replicaset.name", "shop-5c4b"),
            ("oneuptime.change.previous_replicaset", "shop-7d9f"),
        ]
        .map(|(key, value)| (key.to_string(), value.to_string()))
        .into(),
    };
    // The agent that reads the whole cluster does not tell of it: it would be filed under it.
    let agent = Some((
        "33333333-3333-4333-8333-333333333333",
        "kubernetes-agent-eu-1",
    ));
    assert_eq!(changes(&server, agent, &pod("shop-5c4b"), 90).await, []);
    // An app does, whatever its service is called, and a pod no service is named for.
    let app = changes(&server, Some(SHOP), &pod("shop-5c4b"), 100).await;
    assert_eq!(app, [rolled_out]);
    let titles = |changes: Vec<ParsedChangeEventEntry>| -> Vec<String> {
        changes.into_iter().map(|change| change.title).collect()
    };
    let of_no_service = changes(&server, None, &pod("shop-1111"), 200).await;
    assert_eq!(titles(of_no_service), ["Rolled out prod/Shop"]);
    let mut instrumented = pod("shop-2222").to_vec();
    instrumented.push(("telemetry.sdk.name", "opentelemetry"));
    let by_its_sdk = changes(&server, agent, &instrumented, 300).await;
    assert_eq!(titles(by_its_sdk), ["Rolled out prod/Shop"]);
}

#[tokio::test]
async fn one_service_has_at_most_six_changes_an_hour() {
    let server = server();
    assert_eq!(shop(&server, "build-0", 0).await, [""; 0]);
    let mut recorded = 0;
    for build in 1..=10 {
        recorded += shop(&server, &format!("build-{build}"), build).await.len();
    }
    assert_eq!(recorded, 6);
    let next_hour = shop(&server, "build-11", 3600).await;
    assert_eq!(next_hour, ["Deployed shop build-11"]);
}

/// A report of the version before that is handled late puts the old state back: the next
/// deploy is told of all the same.
#[tokio::test]
async fn a_late_report_of_the_version_before_hides_no_later_deploy() -> TestResult {
    let server = server();
    let state_key = format!(
        "change-detection-latest-{}",
        scope_key(&["service-version", PROJECT, SHOP.0, ""])
    );
    assert_eq!(shop(&server, "1.0.0", 0).await, [""; 0]);
    let before = server.cache.get(&state_key).await?.ok_or("the state")?;
    assert_eq!(shop(&server, "2.0.0", 10).await, ["Deployed shop 2.0.0"]);
    server.cache.set(&state_key, before, SCOPE_TTL).await?;
    assert_eq!(shop(&server, "2.0.0", 80).await, [""; 0]);
    let said = [("service.version", "3.0.0")];
    let deployed = changes(&server, Some(SHOP), &said, 90).await;
    assert_eq!(deployed.len(), 1);
    assert_eq!(
        deployed[0].attributes["oneuptime.change.previous_version"],
        "2.0.0"
    );
    Ok(())
}

/// The next server on the same cache knows what a service ran before: a deploy while OneUptime
/// starts again is told of.
#[tokio::test]
async fn a_deploy_while_the_server_starts_again_is_told_of() -> TestResult {
    for cache in ou_cache::testing::each_server_cache().await? {
        let service_id = uuid::Uuid::new_v4().to_string();
        let service = Some((service_id.as_str(), "shop"));
        let stopped = ChangeDetector::new(Arc::clone(&cache));
        let before = changes(&stopped, service, &[("service.version", "1.0.0")], 0).await;
        assert_eq!(before, []);
        let next = ChangeDetector::new(cache);
        let deployed = changes(&next, service, &[("service.version", "2.0.0")], 60).await;
        let titles: Vec<&str> = deployed
            .iter()
            .map(|change| change.title.as_str())
            .collect();
        assert_eq!(titles, ["Deployed shop 2.0.0"]);
    }
    Ok(())
}

/// Servers behind one Valkey each see the new version, and one of them tells of it.
#[tokio::test]
async fn servers_that_share_valkey_tell_of_a_deploy_once() -> TestResult {
    let url = ou_testkit::or_skip!(ou_testkit::service_url(ou_testkit::VALKEY_URL_VAR)?);
    let valkey: Arc<dyn ServerCache> = Arc::new(ValkeyCacheBackend::connect(&url).await?);
    let servers = [
        ChangeDetector::new(Arc::clone(&valkey)),
        ChangeDetector::new(Arc::clone(&valkey)),
    ];
    let service_id = uuid::Uuid::new_v4().to_string();
    let service = Some((service_id.as_str(), "shop"));
    for version in 0..5 {
        let version = format!("1.{version}.0");
        let said = [("service.version", version.as_str())];
        let (first, second) = tokio::join!(
            changes(&servers[0], service, &said, 0),
            changes(&servers[1], service, &said, 0),
        );
        let told: Vec<String> = [first, second]
            .concat()
            .into_iter()
            .map(|change| change.title)
            .collect();
        if version == "1.0.0" {
            assert_eq!(told, [""; 0]);
        } else {
            assert_eq!(told, [format!("Deployed shop {version}")]);
        }
    }
    Ok(())
}

/// The keys are Node's, so a server that takes over from one knows what every service ran.
#[test]
fn a_scopes_key_is_nodes() {
    let parts = ["service-version", PROJECT, SHOP.0, "pré-\"prod\"\u{1}"];
    assert_eq!(
        scope_key(&parts),
        "724ecf5f5d5b6d13f448228b285f5a2760c52430"
    );
}
