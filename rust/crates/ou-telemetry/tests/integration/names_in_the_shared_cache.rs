//! How much the cache that all projects share keeps of what a sender chose the name of: no more
//! than of a real name, however long it is, and only so much of the containers of one project.

use ou_cache::{CacheBackend, CacheError, LocalCacheBackend};
use ou_telemetry::discovery::DiscoveredResource;
use ou_telemetry::otlp_codec::{AnyValue, KeyValue};
use ou_telemetry::service_resolution::{
    RequestFiling, ServiceResolution, ServiceResolutionError, TelemetryServiceResolver,
    TelemetryServiceStore, CONTAINER_NAME_CACHE_TTL, DOCKER_CONTAINER_NAME_CACHE_NAMESPACE,
};
use parking_lot::Mutex;
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A store that finds every service and every resource: each by its name.
struct Found;

fn found(name: &str) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
    Ok(Some(ServiceResolution {
        service_id: name.chars().take(20).collect(),
        retain_telemetry_data_for_days: None,
        telemetry_retention_config: None,
    }))
}

#[async_trait::async_trait]
impl TelemetryServiceStore for Found {
    async fn find_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        found(service_name)
    }

    async fn create_service(
        &self,
        _project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        Err(ServiceResolutionError::NotFound(service_name.to_string()))
    }

    async fn find_or_create_resource(
        &self,
        _project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        found(&resource.identifier)
    }
}

/// What a cache was given: the key, the bytes of it and its value, and how long it is to keep them.
type Given = (String, usize, Duration);

/// A shared cache that notes what it is given.
struct Noted {
    cache: LocalCacheBackend,
    given: Mutex<Vec<Given>>,
}

impl Noted {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            cache: LocalCacheBackend::new(100_000),
            given: Mutex::new(Vec::new()),
        })
    }

    fn largest(&self) -> Option<usize> {
        self.given.lock().iter().map(|(_, bytes, _)| *bytes).max()
    }

    /// The names of `project_id`'s Docker containers that it was given.
    fn containers_of(&self, project_id: &str) -> Vec<Given> {
        let begins = format!("{DOCKER_CONTAINER_NAME_CACHE_NAMESPACE}-{project_id}:");
        let given = self.given.lock();
        let of_project = given.iter().filter(|(key, ..)| key.starts_with(&begins));
        of_project.cloned().collect()
    }
}

#[async_trait::async_trait]
impl CacheBackend for Noted {
    async fn get(&self, key: &str) -> Result<Option<String>, CacheError> {
        self.cache.get(key).await
    }

    async fn set(&self, key: &str, value: String, ttl: Duration) -> Result<(), CacheError> {
        let bytes = key.len() + value.len();
        self.given.lock().push((key.to_string(), bytes, ttl));
        self.cache.set(key, value, ttl).await
    }

    async fn delete(&self, key: &str) -> Result<(), CacheError> {
        self.cache.delete(key).await
    }
}

fn resource(attributes: &[(&str, &str)]) -> Vec<KeyValue> {
    attributes
        .iter()
        .map(|(key, value)| KeyValue {
            key: (*key).to_string(),
            value: AnyValue::String((*value).to_string()),
        })
        .collect()
}

/// What a resource of `project_id` is filed under.
async fn filed_under(
    resolver: &TelemetryServiceResolver,
    project_id: &str,
    attributes: &[(&str, &str)],
) -> Result<String, ServiceResolutionError> {
    let filing = RequestFiling::default();
    let entity = resolver
        .primary_entity(project_id, &resource(attributes), &filing)
        .await?;
    Ok(entity.id)
}

#[tokio::test]
async fn a_name_takes_as_much_room_as_a_real_one_however_long_it_is() -> TestResult {
    let long = "n".repeat(1024 * 1024);
    let long = long.as_str();
    let resources: [&[(&str, &str)]; 8] = [
        &[
            ("container.runtime", "docker"),
            ("container.id", long),
            ("container.name", "shop"),
        ],
        &[
            ("container.runtime", "podman"),
            ("container.id", "4f1c"),
            ("container.name", long),
        ],
        &[("host.name", long), ("os.type", "linux")],
        &[("k8s.cluster.name", long)],
        &[("faas.name", long), ("faas.instance", "1")],
        &[("faas.name", "orders"), ("faas.instance", long)],
        &[("service.name", long), ("browser.platform", "Linux")],
        &[("service.name", "shop"), ("browser.platform", long)],
    ];
    for attributes in resources {
        let cache = Noted::new();
        let resolver = TelemetryServiceResolver::new(Arc::new(Found), cache.clone());
        filed_under(&resolver, "project-1", attributes).await?;
        let largest = cache.largest().ok_or("nothing was kept")?;
        let names: Vec<&str> = attributes.iter().map(|(key, _)| *key).collect();
        assert!(largest < 2_000, "{names:?}: {largest} bytes");
    }
    Ok(())
}

/// The logs of a container name only its id.
#[tokio::test]
async fn containers_are_told_apart_by_their_ids_however_long() -> TestResult {
    let cache = Noted::new();
    let resolver = TelemetryServiceResolver::new(Arc::new(Found), cache.clone());
    let long = "0".repeat(10_000);
    let ids = [format!("{long}1"), format!("{long}2"), "4f1c".to_string()];
    let names = ["/cart-1".to_string(), "/shop-1".to_string(), long.clone()];
    let docker = ("container.runtime", "docker");
    for (id, name) in ids.iter().zip(&names) {
        let metrics = [docker, ("container.id", id), ("container.name", name)];
        filed_under(&resolver, "project-1", &metrics).await?;
    }
    // Another server reads them from the cache.
    let other = TelemetryServiceResolver::new(Arc::new(Found), cache);
    for (id, service) in ids.iter().zip(["cart", "shop", "00000000000000000000"]) {
        for resolver in [&resolver, &other] {
            let logs = [docker, ("container.id", id.as_str())];
            assert_eq!(filed_under(resolver, "project-1", &logs).await?, service);
        }
    }
    Ok(())
}

/// A name is kept for a day while there is room for it, then for some minutes, and then not at
/// all, however many containers a project says it has.
#[tokio::test]
async fn the_containers_of_a_project_take_so_much_of_the_cache() -> TestResult {
    const MIB: usize = 1024 * 1024;
    let cache = Noted::new();
    let resolver = TelemetryServiceResolver::new(Arc::new(Found), cache.clone());
    // As long as a name is kept.
    let name = "\u{1F433}".repeat(512);
    let docker = ("container.runtime", "docker");
    for container in 0..20_000 {
        let id = container.to_string();
        let metrics = [docker, ("container.id", &id), ("container.name", &name)];
        filed_under(&resolver, "project-1", &metrics).await?;
    }
    let (for_a_day, for_less): (Vec<Given>, Vec<Given>) = cache
        .containers_of("project-1")
        .into_iter()
        .partition(|(_, _, ttl)| *ttl == CONTAINER_NAME_CACHE_TTL);
    for (kept, at_least) in [(&for_a_day, 5_000), (&for_less, 5_000)] {
        let bytes: usize = kept.iter().map(|(_, bytes, _)| bytes).sum();
        assert!(kept.len() > at_least, "{} containers", kept.len());
        assert!(bytes < 16 * MIB, "{bytes} bytes");
    }

    // The metrics of a container say its name again long before it is gone: until then its logs
    // are its service's, on each server.
    let (key, _, kept_for) = for_less
        .first()
        .ok_or("none was kept for less than a day")?;
    assert!(*kept_for >= Duration::from_secs(600), "{kept_for:?}");
    let id = key.rsplit(':').next().ok_or("the key has no id")?;
    let other = TelemetryServiceResolver::new(Arc::new(Found), cache.clone());
    let logs = [docker, ("container.id", id)];
    let service = filed_under(&other, "project-1", &logs).await?;
    assert_eq!(service, "\u{1F433}".repeat(20));

    // And no other project has less room for it.
    let metrics = [docker, ("container.id", "4f1c"), ("container.name", "shop")];
    filed_under(&resolver, "project-2", &metrics).await?;
    let of_other: Vec<Duration> = cache
        .containers_of("project-2")
        .into_iter()
        .map(|(_, _, ttl)| ttl)
        .collect();
    assert_eq!(of_other, [CONTAINER_NAME_CACHE_TTL]);
    Ok(())
}
