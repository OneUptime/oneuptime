use super::*;
use crate::stored_stacks::StoredStacks;
use crate::ttl_cache::SystemClock;
use crate::wal_writer::WalBatchWriter;

/// Files each resource's telemetry under its entity, finding or making its service and the
/// resources it names, with retention overrides and fenced maintenance.
pub struct TelemetryServiceResolver {
    store: Arc<dyn TelemetryServiceStore>,
    shared: Arc<dyn CacheBackend>,
    resolutions: LocalCacheBackend,
    /// The services that can be neither found nor created, and why.
    unresolved_services: LocalCacheBackend,
    resource_resolutions: LocalCacheBackend,
    container_names: LocalCacheBackend,
    /// The room the shared cache has for them.
    container_name_room: CacheRoom,
    fleet_names: LocalCacheBackend,
    /// `cloudAppIdMemo`.
    pub(crate) cloud_app_ids: LocalCacheBackend,
    /// The rows of the cloud resources a cloud's monitoring tells of, by identity; empty
    /// for one the project has no room for.
    pub(crate) monitored_resource_ids: LocalCacheBackend,
    /// What a probe reads of what agents name.
    pub(crate) probe_reads: LocalCacheBackend,
    dashboard_url: DashboardUrl,
    /// What says that a service or another resource was deleted or renamed.
    config_versions: Option<Arc<TelemetryConfigVersions>>,
    maintenance_fences: LocalCacheBackend,
    /// The deploys and rollouts the resources it resolves tell of.
    pub(crate) change_detector: ChangeDetector,
    /// The call stacks of profiles that are stored.
    pub(crate) stored_stacks: Arc<StoredStacks>,
}

impl std::fmt::Debug for TelemetryServiceResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TelemetryServiceResolver")
            .field("resolutions", &self.resolutions)
            .field("resource_resolutions", &self.resource_resolutions)
            .field("container_names", &self.container_names)
            .finish()
    }
}

/// The container runtimes whose containers are services of their own.
#[derive(Debug, Clone, Copy)]
pub(super) enum ContainerRuntime {
    Docker,
    Podman,
}

impl ContainerRuntime {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        }
    }

    pub(super) fn cache_namespace(self) -> &'static str {
        match self {
            Self::Docker => DOCKER_CONTAINER_NAME_CACHE_NAMESPACE,
            Self::Podman => PODMAN_CONTAINER_NAME_CACHE_NAMESPACE,
        }
    }

    /// Whether a resource says it is from this runtime's container.
    pub(super) fn runs(self, attributes: &[KeyValue]) -> bool {
        attributes.iter().any(|kv| {
            kv.key == "container.runtime"
                && matches!(&kv.value, AnyValue::String(runtime) if runtime == self.name())
        })
    }
}

/// What keeping a resource's row found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum KeptRow {
    /// It was kept in this window already.
    KeptLately,
    /// It is kept now.
    Kept,
    /// It is gone.
    Gone,
}

impl TelemetryServiceResolver {
    /// A resolver over `store`, sharing what it finds with other processes through `shared`.
    pub fn new(store: Arc<dyn TelemetryServiceStore>, shared: Arc<dyn CacheBackend>) -> Self {
        Self {
            store,
            change_detector: ChangeDetector::new(Arc::new(LocalCacheBackend::new(
                SERVICE_RESOLUTION_CACHE_MAX_ENTRIES,
            ))),
            shared,
            resolutions: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            unresolved_services: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            resource_resolutions: LocalCacheBackend::new(SERVICE_RESOLUTION_CACHE_MAX_ENTRIES),
            container_names: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            container_name_room: CacheRoom::new(
                "container names",
                MAX_CONTAINER_NAME_BYTES_PER_PROJECT,
                MAX_CONTAINER_NAME_BYTES,
                &[CONTAINER_NAME_CACHE_TTL, MORE_CONTAINER_NAMES_CACHE_TTL],
            ),
            fleet_names: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            cloud_app_ids: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            monitored_resource_ids: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            probe_reads: LocalCacheBackend::new(CONTAINER_NAME_MEMO_MAX_ENTRIES),
            dashboard_url: DashboardUrl::default(),
            config_versions: None,
            maintenance_fences: LocalCacheBackend::new(MAINTENANCE_FENCE_MAX_ENTRIES),
            stored_stacks: Arc::new(StoredStacks::new(Arc::new(SystemClock))),
        }
    }

    /// The same, keeping what each service and Deployment runs in `cache`, from which all
    /// servers, and the next one, know what is a deploy.
    pub fn with_versions_kept_in(mut self, cache: Arc<dyn ServerCache>) -> Self {
        self.change_detector = ChangeDetector::new(cache);
        self
    }

    /// The same, hearing from `versions` of the services and other resources that are deleted or
    /// get another name: which one a name stands for is looked up again.
    pub fn with_names_told_by(mut self, versions: Arc<TelemetryConfigVersions>) -> Self {
        self.config_versions = Some(versions);
        self
    }

    /// The same, with the dashboard at `dashboard_url`, for the links of the lines it writes
    /// in a record's feed.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = dashboard_url;
        self
    }

    /// Hears from `wal_writer` which call stacks of profiles ClickHouse took of what it drains:
    /// the samples of those go without their frames.
    pub fn hear_of_stacks_from(&self, wal_writer: &WalBatchWriter) {
        wal_writer.add_flush_observer(self.stored_stacks.clone());
    }

    /// Where the dashboard is.
    pub fn dashboard_url(&self) -> &DashboardUrl {
        &self.dashboard_url
    }

    /// The entity the rows of a resource with `attributes`, in a request filed as `filing`,
    /// are filed under.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Result<PrimaryEntity, ServiceResolutionError> {
        self.resolve_primary_entity(
            project_id,
            attributes,
            filing,
            Batch::of(TelemetryPillar::Metrics),
        )
        .await
        .map(|resolved| resolved.entity)
    }

    /// Indexes ingested metric names, metadata, and service associations in the
    /// PostgreSQL `MetricType` catalog (non-fatal best-effort).
    pub async fn index_metrics(&self, project_id: &str, metrics: &[MetricTypeEntry]) {
        if !metrics.is_empty() {
            self.store.index_metrics(project_id, metrics).await;
        }
    }

    /// Underlying PostgreSQL pool when backed by [`PgTelemetryServiceStore`].
    pub fn pg_pool(&self) -> Option<&PgPool> {
        self.store.pg_pool()
    }

    /// Finds or auto-creates a non-service infrastructure resource via L1/L2 cache + store; none
    /// when that failed, for who can do without it until the next batch.
    pub async fn resolve_or_discover_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> Option<ServiceResolution> {
        self.resolve_non_service_resource(project_id, resource)
            .await
            .ok()
            .flatten()
    }

    /// Promotes `oneuptime.label.*` labels onto an already-discovered resource row.
    pub async fn touch_discovered_resource_labels(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        resource_id: &str,
        labels: &[String],
    ) {
        if labels.is_empty() {
            return;
        }
        if self
            .claim_maintenance_fence(kind.cache_prefix(), resource_id, Some("labels"))
            .await
        {
            self.store
                .attach_resource_labels(project_id, kind, resource_id, labels)
                .await;
        }
    }

    /// Claims a 5-minute maintenance fence for EntityRegistry reconciliation.
    pub async fn claim_entity_registry_fence(&self, project_id: &str, fence_sig: &str) -> bool {
        self.claim_maintenance_fence("entity-reconcile", project_id, Some(fence_sig))
            .await
    }

    /// Keeps what a batch of `signal` says of its resource's `entities` in the project's
    /// Inventory. Each kind of telemetry is heard once a window, told apart by its signal and by
    /// the details it says: what only the metrics of a host carry is written with their first
    /// batch, however many logs came before it. What another kind said in this window, word for
    /// word, is not written again.
    pub(crate) async fn keep_items(
        &self,
        project_id: &str,
        entities: &[ExtractedRegistryEntity],
        attributes: &[KeyValue],
        signal: TelemetryPillar,
        now: DateTime<Utc>,
    ) {
        let Some(pool) = self.pg_pool() else {
            return;
        };
        let named = registry_signature(entities, attributes);
        let kind = digest(&format!("{named} {signal:?} {}", details_said(entities)));
        if !self.claim_entity_registry_fence(project_id, &kind).await {
            return;
        }
        let said = digest(&format!("{named} {}", all_said(entities)));
        let is_new = self.claim_said_fence(project_id, &said).await;
        // What runs on what is the same whatever else is said: the first of the window writes it.
        let is_first = self.claim_said_fence(project_id, &named).await;
        if !is_new && !is_first {
            return;
        }
        let teller = Teller {
            cache: self.shared.as_ref(),
            signal,
        };
        let linked = write_items(pool, project_id, entities, attributes, Some(teller), now).await;
        if is_first {
            write_relationships(pool, project_id, &linked, now).await;
        }
    }

    /// Whether nobody said `said` of a project's items in this window.
    async fn claim_said_fence(&self, project_id: &str, said: &str) -> bool {
        self.claim_fence("entity-reconcile", project_id, Some(said), SAID_WINDOW)
            .await
    }

    /// Finds or creates each of `resources` and keeps it, at most once a fence window: that
    /// it was seen, what the batch says of it, and its labels. Those found, in the order
    /// given, and among them those of which the store did not answer whether they are there.
    pub(super) async fn keep_resources(
        &self,
        project_id: &str,
        resources: Vec<DiscoveredResource>,
        labels: &[String],
        signal: TelemetryPillar,
    ) -> Vec<(
        DiscoveredResource,
        Result<ServiceResolution, ServiceResolutionError>,
    )> {
        let mut kept = Vec::with_capacity(resources.len());
        // Whether the batch is a database's own telemetry, found in its row: the machine its
        // collector runs on is not what it describes (`getDiscoverableHostName`).
        let mut is_a_database_s = false;
        for resource in resources {
            if resource.kind == NonServiceResourceKind::Host && is_a_database_s {
                continue;
            }
            let describes_a_database =
                resource.kind == NonServiceResourceKind::DatabaseServer && resource.owns_batch;
            let mut resolution = match self
                .resolve_non_service_resource(project_id, &resource)
                .await
            {
                Ok(Some(resolution)) => resolution,
                Ok(None) => continue,
                Err(err) => {
                    // Whether the database has a row is not known, so the host is not added.
                    is_a_database_s |= describes_a_database;
                    kept.push((resource, Err(err)));
                    continue;
                }
            };
            let mut row = self
                .keep_resource(
                    project_id,
                    &resource,
                    &resolution.service_id,
                    labels,
                    signal,
                )
                .await;
            if row == KeptRow::Gone {
                // Deleted while its id was remembered: looked for as on first contact. A database
                // is the row that owns its endpoint now, or a new one where one may be made.
                self.forget_resource(project_id, &resource).await;
                resolution = match self
                    .resolve_non_service_resource(project_id, &resource)
                    .await
                {
                    Ok(Some(again)) => again,
                    Ok(None) => continue,
                    Err(err) => {
                        is_a_database_s |= describes_a_database;
                        kept.push((resource, Err(err)));
                        continue;
                    }
                };
                row = self
                    .keep_resource(
                        project_id,
                        &resource,
                        &resolution.service_id,
                        labels,
                        signal,
                    )
                    .await;
            }
            if row == KeptRow::Kept && resource.kind == NonServiceResourceKind::Host {
                self.link_host_to_proxmox_guest(
                    project_id,
                    &resolution.service_id,
                    &resource.identifier,
                )
                .await;
                let host_id_attribute = resource
                    .facts
                    .iter()
                    .find(|(column, _)| *column == "hostId")
                    .map(|(_, value)| value.as_str());
                self.link_host_to_openstack(
                    project_id,
                    &resolution.service_id,
                    &resource.identifier,
                    host_id_attribute,
                )
                .await;
            }
            is_a_database_s |= describes_a_database;
            kept.push((resource, Ok(resolution)));
        }
        kept
    }

    /// Keeps a resource's row, at most once a fence window: that it was seen, what the batch says
    /// of it, and its labels.
    async fn keep_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
        resource_id: &str,
        labels: &[String],
        signal: TelemetryPillar,
    ) -> KeptRow {
        // What a fence's window holds back for a web or mobile app is each signal's.
        let subscope =
            (resource.kind == NonServiceResourceKind::RumApplication).then(|| signal.config_key());
        let scope = resource.kind.fence_scope();
        if !self
            .claim_maintenance_fence(scope, resource_id, subscope)
            .await
        {
            return KeptRow::KeptLately;
        }
        let is_there = self
            .store
            .touch_resource_maintenance(project_id, resource, resource_id, labels, signal)
            .await;
        if is_there {
            KeptRow::Kept
        } else {
            KeptRow::Gone
        }
    }

    /// The entity a resource's telemetry is filed under, with its retention overrides. Keeps
    /// every resource the attributes name ([`Self::keep_resources`]), and the serverless
    /// function's instance or the RUM application's client among them.
    pub async fn resolve_primary_entity(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        batch: Batch,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let resolved = self
            .resolve_primary_entity_and_parents(project_id, attributes, filing, batch)
            .await?;
        self.record_serverless_instance(project_id, attributes, &resolved.infra_ids)
            .await;
        self.record_rum_client(project_id, attributes, filing, &resolved.entity)
            .await;
        Ok(resolved)
    }

    /// Node's live inventory of a function's instances (`autoDiscoverServerless`): the
    /// instance a resource names (`faas.instance`, trimmed) is recorded under the
    /// function the resolver found.
    async fn record_serverless_instance(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        infra_ids: &BTreeMap<NonServiceResourceKind, String>,
    ) {
        let Some(function_id) = infra_ids
            .get(&NonServiceResourceKind::ServerlessFunction)
            .filter(|id| !id.is_empty())
        else {
            return;
        };
        let Some(instance) = string_attribute(attributes, "faas.instance") else {
            return;
        };
        let write = self
            .store
            .record_serverless_instance(project_id, function_id, instance);
        self.once_a_window("serverless-fn-instance", function_id, instance, write)
            .await;
    }

    /// Node's live inventory of a RUM application's clients (`autoDiscoverRum`): the browser's
    /// platform a resource names, or else the device's model, is recorded under the
    /// application the resolver found.
    async fn record_rum_client(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        entity: &PrimaryEntity,
    ) {
        if entity.entity_type != RUM_APPLICATION_ENTITY_TYPE {
            return;
        }
        let (Some(kind), Some(client)) = (
            filing.rum_client(attributes),
            string_attribute(attributes, "browser.platform")
                .or_else(|| string_attribute(attributes, "device.model.identifier")),
        ) else {
            return;
        };
        let write = self
            .store
            .record_rum_client(project_id, &entity.id, client, kind);
        self.once_a_window("rum-client", &entity.id, client, write)
            .await;
    }

    /// Does `write`, which records that `name`, a part of the resource `resource_id`, was seen
    /// now, at most once a fence window. One that fails is logged, and the next batch tries
    /// again: a batch is not refused for its sake.
    async fn once_a_window(
        &self,
        scope: &str,
        resource_id: &str,
        name: &str,
        write: impl Future<Output = Result<(), ServiceResolutionError>> + Send,
    ) {
        let fence_id = format!("{resource_id}:{name}");
        if !self.claim_maintenance_fence(scope, &fence_id, None).await {
            return;
        }
        if let Err(err) = write.await {
            self.release_maintenance_fence(scope, &fence_id).await;
            tracing::warn!(
                scope,
                resource_id,
                name,
                error = %err,
                "A part of a resource was seen but not recorded; the next batch tries again."
            );
        }
    }

    /// [`Self::resolve_primary_entity`] without the instances it records.
    pub(super) async fn resolve_primary_entity_and_parents(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
        batch: Batch,
    ) -> Result<ResolvedPrimaryEntity, ServiceResolutionError> {
        let labels = extract_oneuptime_label_names(attributes);
        let unknown = ResolvedPrimaryEntity {
            entity: PrimaryEntity {
                id: project_id.to_string(),
                entity_type: UNKNOWN_ENTITY_TYPE,
            },
            entity_name: None,
            retain_telemetry_data_for_days: None,
            telemetry_retention_config: None,
            infra_ids: BTreeMap::new(),
            database: None,
            service_name_from_fallback: false,
        };

        // 1. RUM clients (browser/mobile keys or RUM resource attributes) belong to
        // their `RumApplication`, never a backend `Service` or `Host`.
        if let Some(client) = filing.rum_client(attributes) {
            let app_identifier = filing
                .pinned_service_name
                .map(js_trim)
                .filter(|s| !s.is_empty())
                .or_else(|| string_attribute(attributes, "service.name"));
            let Some(app_identifier) = app_identifier else {
                return Ok(unknown);
            };
            let application = discovery::rum_application(app_identifier, client, attributes);
            let kept = self
                .keep_resources(project_id, vec![application], &labels, batch.signal)
                .await
                .into_iter()
                .next();
            let Some((_, resolution)) = kept else {
                return Ok(unknown);
            };
            let resolution = resolution?;
            return Ok(ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: RUM_APPLICATION_ENTITY_TYPE,
                },
                entity_name: Some(app_identifier.to_string()),
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                ..unknown
            });
        }

        // 2. Every resource the attributes name is kept, whoever owns the batch: the service
        // on a host keeps the host (`#14440` Finding 2).
        let discovered = discovery::discover(attributes, batch);
        let database = discovered
            .iter()
            .find_map(|resource| resource.database.clone());
        let kept = self
            .keep_resources(project_id, discovered, &labels, batch.signal)
            .await;
        let infra_ids: BTreeMap<NonServiceResourceKind, String> = kept
            .iter()
            .filter_map(|(resource, resolution)| {
                let resolution = resolution.as_ref().ok()?;
                Some((resource.kind, resolution.service_id.clone()))
            })
            .collect();

        // 3. A named service (`pinned_service_name` -> `service.name` -> header -> container)
        // owns the batch; else the first resource that can, as for a service that can be neither
        // found nor created: neither its telemetry nor the rest of the request is lost.
        let named = match self.service_name(project_id, attributes, filing).await {
            Some((service_name, from_fallback)) => {
                let service_name = service_name_as_kept(&service_name);
                let facts = discovery::service_facts(attributes);
                let resolved = self
                    .resolve_and_keep_service(project_id, &service_name, &facts, &labels)
                    .await;
                match resolved {
                    Ok(resolution) => Some((service_name, from_fallback, resolution)),
                    Err(ServiceResolutionError::NotFound(_)) => None,
                    Err(err) => return Err(err),
                }
            }
            None => None,
        };
        if let Some((service_name, service_name_from_fallback, resolution)) = named {
            return Ok(ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: SERVICE_ENTITY_TYPE,
                },
                entity_name: Some(service_name),
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                infra_ids,
                database,
                service_name_from_fallback,
            });
        }
        // One that could not be read now may be there the next time: filed under the project, its
        // telemetry would stay there, out of reach of the owners and the labels of the resource.
        let owner = kept
            .into_iter()
            .find(|(resource, _)| resource.owns_batch)
            .map(|(resource, resolution)| Ok((resource, resolution?)))
            .transpose()?;
        Ok(match owner {
            Some((resource, resolution)) => ResolvedPrimaryEntity {
                entity: PrimaryEntity {
                    id: resolution.service_id,
                    entity_type: resource.kind.entity_type(),
                },
                // A database's telemetry is called what it is shown as (`database/<name>`),
                // `Database` when it names no engine or endpoint.
                entity_name: if resource.kind == NonServiceResourceKind::DatabaseServer {
                    resource.name
                } else {
                    Some(resource.identifier)
                },
                retain_telemetry_data_for_days: resolution.retain_telemetry_data_for_days,
                telemetry_retention_config: resolution.telemetry_retention_config,
                infra_ids,
                database,
                service_name_from_fallback: false,
            },
            None => ResolvedPrimaryEntity {
                infra_ids,
                database,
                ..unknown
            },
        })
    }

    /// Computes OneUptime cross-cutting resource attribution stamps
    /// (`oneuptime.service.*`, `oneuptime.host.*`, `oneuptime.docker.host.*`,
    /// `oneuptime.podman.host.*`, `oneuptime.kubernetes.cluster.*`,
    /// `oneuptime.database.server.*`) matching `Telemetry.ts:525-596`.
    pub async fn resolve_resource_stamps(
        &self,
        attributes: &[KeyValue],
        resolved: &ResolvedPrimaryEntity,
    ) -> std::collections::BTreeMap<String, String> {
        let mut stamps = std::collections::BTreeMap::new();
        let entity_id = resolved.entity.id.trim();
        let entity_name = resolved
            .entity_name
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        if !entity_id.is_empty() {
            match resolved.entity.entity_type {
                SERVICE_ENTITY_TYPE => {
                    stamps.insert("oneuptime.service.id".to_string(), entity_id.to_string());
                    if let Some(name) = entity_name {
                        stamps.insert(SERVICE_NAME_STAMP.to_string(), name.to_string());
                    }
                }
                HOST_ENTITY_TYPE => {
                    stamps.insert("oneuptime.host.id".to_string(), entity_id.to_string());
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.host.name".to_string(), name.to_string());
                    }
                }
                DOCKER_HOST_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.docker.host.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.docker.host.name".to_string(), name.to_string());
                    }
                }
                PODMAN_HOST_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.podman.host.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert("oneuptime.podman.host.name".to_string(), name.to_string());
                    }
                }
                KUBERNETES_CLUSTER_ENTITY_TYPE => {
                    stamps.insert(
                        "oneuptime.kubernetes.cluster.id".to_string(),
                        entity_id.to_string(),
                    );
                    if let Some(name) = entity_name {
                        stamps.insert(
                            "oneuptime.kubernetes.cluster.name".to_string(),
                            name.to_string(),
                        );
                    }
                }
                _ => {}
            }
        }

        // What a service, or another owner, runs on: each stamped by its row and its name.
        for (kind, prefix, name) in [
            (
                NonServiceResourceKind::KubernetesCluster,
                "oneuptime.kubernetes.cluster",
                string_attribute(attributes, "k8s.cluster.name"),
            ),
            (
                NonServiceResourceKind::DockerHost,
                "oneuptime.docker.host",
                discovery::container_host_name(attributes),
            ),
            (
                NonServiceResourceKind::PodmanHost,
                "oneuptime.podman.host",
                discovery::container_host_name(attributes),
            ),
            (
                NonServiceResourceKind::Host,
                "oneuptime.host",
                string_attribute(attributes, "host.name"),
            ),
        ] {
            let id_key = format!("{prefix}.id");
            if stamps.contains_key(&id_key) {
                continue;
            }
            if let (Some(id), Some(name)) = (resolved.infra_ids.get(&kind), name) {
                stamps.insert(id_key, id.clone());
                stamps.insert(format!("{prefix}.name"), name.to_string());
            }
        }

        // The names the pages filter by, where the resource wrote them another way: a cloud
        // platform by its one name, a Function App by the function its row is found by, and
        // an IoT fleet as OneUptime stores it.
        if let Some(platform) = string_attribute(attributes, "cloud.platform") {
            let normalized = cloud_platform::normalize_platform(platform);
            if normalized != platform {
                stamps.insert(
                    "resource.cloud.platform".to_string(),
                    normalized.to_string(),
                );
            }
        }
        if let Some((name, true)) = discovery::serverless_function(attributes) {
            stamps.insert("resource.faas.name".to_string(), name.to_string());
        }
        if let (Some(sent), Some(fleet_id)) = (
            string_attribute(attributes, "iot.fleet.name"),
            resolved.infra_ids.get(&NonServiceResourceKind::IoTFleet),
        ) {
            if let Some(stored) = self.stored_fleet_name(fleet_id).await {
                if stored != sent && same_text(&stored) == same_text(sent) {
                    stamps.insert("resource.iot.fleet.name".to_string(), stored);
                }
            }
        }

        // The database the rows are of, found in its row, whatever owns them: its id, which
        // monitors link by, and what it is shown as (`getAttributesForDatabaseServerIdAndName`).
        if let (Some(id), Some(name)) = (resolved.database_id(), resolved.database_name()) {
            stamps.insert("oneuptime.database.server.id".to_string(), id.to_string());
            stamps.insert("oneuptime.database.server.name".to_string(), name);
        }

        stamps
    }

    /// `getStoredIoTFleetName`: what an IoT fleet is called now, read once a minute.
    pub(super) async fn stored_fleet_name(&self, fleet_id: &str) -> Option<String> {
        if let Some(name) = self.fleet_names.get(fleet_id).await.ok().flatten() {
            return Some(name);
        }
        let name: Option<String> =
            sqlx::query_scalar(r#"SELECT "name" FROM "IoTFleet" WHERE "_id" = $1::uuid"#)
                .bind(fleet_id)
                .fetch_optional(self.pg_pool()?)
                .await
                .ok()
                .flatten();
        let name = name
            .map(|name| js_trim(&name).to_string())
            .filter(|name| !name.is_empty())?;
        let _ = self
            .fleet_names
            .set(fleet_id, name.clone(), Duration::from_secs(60))
            .await;
        Some(name)
    }

    /// What the names of `table`'s rows in `project_id` are remembered by: the project, and which
    /// generation of them this is once one was deleted or renamed.
    pub(crate) async fn names_of(&self, project_id: &str, table: &str) -> String {
        let generation = match &self.config_versions {
            Some(versions) => versions.names_generation(table, project_id).await,
            None => String::new(),
        };
        if generation.is_empty() {
            project_id.to_string()
        } else {
            format!("{project_id}:{generation}")
        }
    }

    /// What a service's row is remembered by: its name as it was sent. Another spelling can be
    /// another service's, which PostgreSQL alone can tell.
    async fn service_cache_key(&self, project_id: &str, service_name: &str) -> String {
        let names = self.names_of(project_id, SERVICE_TABLE).await;
        format!("{names}:{service_name}")
    }

    /// What a resource's row is remembered by, in this process and in the shared cache: its
    /// kind and its identifier as it was sent, as [`Self::service_cache_key`] - but a machine's
    /// name in the one spelling it is kept in.
    async fn resource_cache_keys(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> (String, String) {
        let identity = if resource.kind.is_a_machine() {
            same_text(&resource.identifier)
        } else {
            resource.identifier.clone()
        };
        let names = self.names_of(project_id, resource.kind.table().table).await;
        let identity = in_a_key(&identity);
        let key = format!("{names}:{}:{identity}", resource.kind.cache_prefix());
        let shared_key = format!("{RESOURCE_RESOLUTION_CACHE_NAMESPACE}-{key}");
        (key, shared_key)
    }

    /// Forgets the row a resource was remembered by (`DiscoveredResourceIdCache.forget`).
    pub(super) async fn forget_resource(&self, project_id: &str, resource: &DiscoveredResource) {
        let (key, shared_key) = self.resource_cache_keys(project_id, resource).await;
        let _ = self.resource_resolutions.delete(&key).await;
        let _ = self.shared.delete(&shared_key).await;
    }

    /// The row of a resource; none when it is not there and cannot be made, now or the next time.
    /// An error when the store did not answer.
    pub(super) async fn resolve_non_service_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let (key, shared_key) = self.resource_cache_keys(project_id, resource).await;
        if let Some(memoed) = read_resolution(&self.resource_resolutions, &key).await {
            return Ok(Some(memoed));
        }
        if let Some(cached) = read_resolution(self.shared.as_ref(), &shared_key).await {
            let _ = self
                .resource_resolutions
                .set(
                    &key,
                    serde_json::to_string(&cached).unwrap_or_default(),
                    RESOLUTION_MEMO_TTL,
                )
                .await;
            return Ok(Some(cached));
        }
        let found = match resource.database.as_deref() {
            Some(report) => self
                .store
                .find_or_create_database(project_id, report)
                .await
                .map(|found| found.map(|found| (found.resolution, found.cacheable))),
            None => self
                .store
                .find_or_create_resource(project_id, resource)
                .await
                .map(|found| found.map(|resolution| (resolution, true))),
        };
        match found {
            Ok(Some((resolved, cacheable))) => {
                if cacheable {
                    let json = serde_json::to_string(&resolved).unwrap_or_default();
                    let _ = self
                        .resource_resolutions
                        .set(&key, json.clone(), RESOLUTION_MEMO_TTL)
                        .await;
                    let _ = self
                        .shared
                        .set(&shared_key, json, SERVICE_RESOLUTION_CACHE_TTL)
                        .await;
                }
                Ok(Some(resolved))
            }
            Ok(None) => Ok(None),
            Err(err) => {
                tracing::debug!(
                    project_id,
                    kind = resource.kind.entity_type(),
                    identifier = resource.identifier.as_str(),
                    error = %err,
                    "A resource was neither found nor created."
                );
                match err {
                    ServiceResolutionError::NotFound(_) => Ok(None),
                    ServiceResolutionError::Store(_) => Err(err),
                }
            }
        }
    }

    /// `tryLinkHostToProxmoxGuest`: a host called what a Proxmox guest of its project is
    /// called is (almost certainly) the agent running inside that guest, so the host is
    /// linked to the guest's cluster and their pages show each other. On the host's
    /// maintenance fence, so at most one look a host a window; a link made, or found, is
    /// remembered for a day, a miss not at all. Best effort: finding a host never waits on
    /// the Proxmox inventory.
    pub(super) async fn link_host_to_proxmox_guest(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
    ) {
        let cache_key = format!("{HOST_PROXMOX_LINK_CACHE_NAMESPACE}:{project_id}:{host_id}");
        if self.shared.get(&cache_key).await.ok().flatten().is_some() {
            return;
        }
        match self
            .store
            .link_host_to_proxmox_guest(project_id, host_id, host_name)
            .await
        {
            Ok(true) => {
                let _ = self
                    .shared
                    .set(&cache_key, "1".to_string(), HOST_PROXMOX_LINK_CACHE_TTL)
                    .await;
            }
            Ok(false) => {}
            Err(err) => {
                tracing::warn!("Host -> Proxmox guest link failed for host {host_id}: {err}");
            }
        }
    }

    /// `tryLinkHostToOpenStack`: a host that is a part of an OpenStack cloud, the instance its
    /// `host.id` names or a hypervisor its name matches, is linked to that cloud, and its
    /// services are drawn under that part in Topology. On the host's maintenance fence; a link
    /// made, or found, is remembered for a day, a miss not at all. Best effort: finding a host
    /// never waits on the OpenStack inventory.
    pub(super) async fn link_host_to_openstack(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
        host_id_attribute: Option<&str>,
    ) {
        let cache_key = format!("{HOST_OPENSTACK_LINK_CACHE_NAMESPACE}:{project_id}:{host_id}");
        let is_linked = self.shared.get(&cache_key).await.ok().flatten().is_some();
        if !is_linked {
            match self
                .store
                .link_host_to_openstack(project_id, host_id, host_name, host_id_attribute)
                .await
            {
                Ok(true) => {
                    let _ = self
                        .shared
                        .set(&cache_key, "1".to_string(), HOST_OPENSTACK_LINK_CACHE_TTL)
                        .await;
                }
                // Nothing matches, or two parts do: the next window looks again.
                Ok(false) => return,
                Err(err) => {
                    tracing::warn!("Host -> OpenStack link failed for host {host_id}: {err}");
                    return;
                }
            }
        }
        // Every window, not once a day: a map leaves out what has not reported inside its
        // time range, and an instance can move.
        if let Err(err) = self
            .store
            .place_host_in_topology(project_id, host_id, host_name)
            .await
        {
            tracing::warn!("Host -> OpenStack link failed for host {host_id}: {err}");
        }
    }

    /// Whether the maintenance of `entity_id` is this process's to do now: at most once a
    /// window, on one process.
    pub(crate) async fn claim_maintenance_fence(
        &self,
        scope: &str,
        entity_id: &str,
        subscope: Option<&str>,
    ) -> bool {
        self.claim_fence(scope, entity_id, subscope, MAINTENANCE_FENCE_TTL)
            .await
    }

    /// The same, at most once in `window`.
    async fn claim_fence(
        &self,
        scope: &str,
        entity_id: &str,
        subscope: Option<&str>,
        window: Duration,
    ) -> bool {
        let fence_key = fence_key(scope, entity_id, subscope);
        if self
            .maintenance_fences
            .get(&fence_key)
            .await
            .ok()
            .flatten()
            .is_some()
        {
            return false;
        }
        // Check shared Valkey fence across replicas so many pods don't each write `lastSeenAt`.
        if self.shared.get(&fence_key).await.ok().flatten().is_some() {
            // Asked again long before a window is over: another process's began before this
            // (`MAINTENANCE_FENCE_NEGATIVE_MEMO_TTL_SECONDS`).
            let _ = self
                .maintenance_fences
                .set(&fence_key, "1".to_string(), window / 10)
                .await;
            return false;
        }
        let _ = self.shared.set(&fence_key, "1".to_string(), window).await;
        let _ = self
            .maintenance_fences
            .set(&fence_key, "1".to_string(), window)
            .await;
        true
    }

    /// Lets go of a fence whose maintenance failed, so that the next batch does it
    /// (`releaseMaintenanceFences`).
    pub(crate) async fn release_maintenance_fence(&self, scope: &str, entity_id: &str) {
        let fence_key = fence_key(scope, entity_id, None);
        let _ = self.shared.delete(&fence_key).await;
        let _ = self.maintenance_fences.delete(&fence_key).await;
    }

    /// Tells the other servers the `name` of a container, for its logs. Whether that is done with:
    /// so it is where there is no room for the name.
    async fn share_container_name(&self, project_id: &str, key: &str, name: &str) -> bool {
        let room = &self.container_name_room;
        match room.time_for(project_id, key, name, Instant::now()) {
            Some(ttl) => self.shared.set(key, name.to_string(), ttl).await.is_ok(),
            None => true,
        }
    }

    /// The service a resource is from, as Node's `getServiceNameFromAttributes` reads it once
    /// the key's pin is applied: none for a RUM client's; else its `service.name`; else the
    /// `x-oneuptime-service-name` header; else the name of the Docker or Podman container it
    /// is from. The flag is `true` when the name came from a fallback/external source rather
    /// than from a resource `service.name` attribute.
    pub(super) async fn service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        filing: &RequestFiling<'_>,
    ) -> Option<(String, bool)> {
        if filing.rum_client(attributes).is_some() {
            return None;
        }
        if let Some(pinned) = filing
            .pinned_service_name
            .map(js_trim)
            .filter(|pinned| !pinned.is_empty())
        {
            return Some((pinned.to_string(), true));
        }
        let is_a_name = |name: &str| !service_name_as_kept(name).is_empty();
        let named = attributes.iter().find_map(|kv| match &kv.value {
            AnyValue::String(name) if kv.key == "service.name" && is_a_name(name) => {
                Some(name.clone())
            }
            _ => None,
        });
        if let Some(name) = named {
            return Some((name, false));
        }
        if let Some(header) = filing.service_name_header.filter(|h| is_a_name(h)) {
            return Some((header.to_string(), true));
        }
        for runtime in [ContainerRuntime::Docker, ContainerRuntime::Podman] {
            if runtime.runs(attributes) {
                if let Some(name) = self
                    .container_service_name(project_id, attributes, runtime)
                    .await
                {
                    return Some((name, true));
                }
            }
        }
        None
    }

    /// A container's service: its name, less a leading `/` and a trailing replica number.
    /// A container's metrics name it and its id, and its name is kept by id for its logs,
    /// which name only the id.
    pub(super) async fn container_service_name(
        &self,
        project_id: &str,
        attributes: &[KeyValue],
        runtime: ContainerRuntime,
    ) -> Option<String> {
        let container_name = string_attribute(attributes, "container.name");
        let container_id = string_attribute(attributes, "container.id");
        let namespace = runtime.cache_namespace();
        // The shared cache's key (`GlobalCache`'s `<namespace>-<key>`), and this process's.
        let keys = |id: &str| {
            let id = in_a_key(id);
            (
                format!("{namespace}-{project_id}:{id}"),
                format!("{namespace}:{project_id}:{id}"),
            )
        };

        if let (Some(id), Some(name)) = (container_id, container_name.map(kept_name)) {
            let (shared_key, memo_key) = keys(id);
            let memoed = self.container_names.get(&memo_key).await.ok().flatten();
            if memoed.as_deref() != Some(name)
                && self
                    .share_container_name(project_id, &shared_key, name)
                    .await
            {
                let _ = self
                    .container_names
                    .set(&memo_key, name.to_string(), CONTAINER_NAME_MEMO_TTL)
                    .await;
            }
        }

        if let Some(name) = container_name {
            return non_empty(normalize_container_name(name));
        }
        let (shared_key, memo_key) = keys(container_id?);
        if let Ok(Some(memoed)) = self.container_names.get(&memo_key).await {
            return non_empty(normalize_container_name(&memoed));
        }
        let cached = self
            .shared
            .get(&shared_key)
            .await
            .ok()
            .flatten()
            .filter(|cached| !cached.is_empty())?;
        let _ = self
            .container_names
            .set(&memo_key, cached.clone(), CONTAINER_NAME_MEMO_TTL)
            .await;
        non_empty(normalize_container_name(&cached))
    }

    /// The project's service named `service_name` for a source that names nothing else (the
    /// syslog a probe forwards), as Node's `telemetryServiceFromName` files one: found or
    /// created ([`Self::resolve_service`], its name cut to what a service's name holds), and
    /// seen - its `lastSeenAt` moved on - at most once a minute.
    pub async fn resolve_named_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let name = truncate_utf16(service_name, SERVICE_NAME_MAX_LENGTH);
        self.resolve_and_keep_service(project_id, &name, &[], &[])
            .await
    }

    /// The project's service named `service_name` ([`Self::resolve_service`]), kept
    /// ([`Self::keep_service`]). One that was deleted while its id was remembered is looked for
    /// again, as on first contact.
    async fn resolve_and_keep_service(
        &self,
        project_id: &str,
        service_name: &str,
        facts: &[(&'static str, String)],
        labels: &[String],
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let resolution = self.resolve_service(project_id, service_name).await?;
        if self
            .keep_service(project_id, &resolution.service_id, facts, labels)
            .await
        {
            return Ok(resolution);
        }
        let key = self
            .service_cache_key(project_id, &service_name_as_kept(service_name))
            .await;
        let _ = self.resolutions.delete(&key).await;
        let _ = self.shared.delete(&shared_resolution_key(&key)).await;
        let resolution = self.resolve_service(project_id, service_name).await?;
        self.keep_service(project_id, &resolution.service_id, facts, labels)
            .await;
        Ok(resolution)
    }

    /// Keeps a service's row: that it was seen, once a minute, and what its resource says of it
    /// (`facts`) and its labels, once a fence's window. Each different set of facts has a fence
    /// of its own: a new version is written with its first batch, and senders that disagree each
    /// write once a window, not with every batch. `false` when the row is gone.
    async fn keep_service(
        &self,
        project_id: &str,
        service_id: &str,
        facts: &[(&'static str, String)],
        labels: &[String],
    ) -> bool {
        let said = (!facts.is_empty())
            .then(|| hex::encode(Sha256::digest(format!("{facts:?}").as_bytes())));
        let is_described = self
            .claim_maintenance_fence("service", service_id, said.as_deref())
            .await;
        let is_seen = self
            .claim_fence("service-seen", service_id, None, SERVICE_SEEN_WINDOW)
            .await;
        let (facts, labels) = match (is_described, is_seen) {
            (true, _) => (facts, labels),
            (false, true) => (&[][..], &[][..]),
            (false, false) => return true,
        };
        self.store
            .touch_service_maintenance(project_id, service_id, facts, labels)
            .await
    }

    /// The project's service named `service_name`, as Node's `findOrCreateTelemetryService`
    /// resolves it: from this process's cache, else the shared one, else Postgres, where it
    /// is created when it is not there. That a service can be neither found nor created is
    /// logged, and remembered for a minute.
    pub async fn resolve_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let service_name = service_name_as_kept(service_name);
        let key = self.service_cache_key(project_id, &service_name).await;
        if let Some(cached) = self.cached_resolution(&key).await {
            return Ok(cached);
        }
        if let Ok(Some(reason)) = self.unresolved_services.get(&key).await {
            return Err(ServiceResolutionError::NotFound(reason));
        }
        let resolved = match self.store.find_service(project_id, &service_name).await {
            Ok(Some(found)) => Ok(found),
            Ok(None) => self.store.create_service(project_id, &service_name).await,
            Err(err) => Err(err),
        };
        match &resolved {
            Ok(resolution) => self.remember(&key, resolution).await,
            Err(ServiceResolutionError::NotFound(reason)) => {
                tracing::error!(
                    project_id,
                    service_name = service_name.as_str(),
                    reason = reason.as_str(),
                    "A service can be neither found nor created, so nothing is filed under it."
                );
                let ttl = UNRESOLVED_SERVICE_MEMO_TTL;
                let _ = self
                    .unresolved_services
                    .set(&key, reason.clone(), ttl)
                    .await;
            }
            Err(ServiceResolutionError::Store(_)) => {}
        }
        resolved
    }

    pub(super) async fn cached_resolution(&self, key: &str) -> Option<ServiceResolution> {
        if let Some(memoed) = read_resolution(&self.resolutions, key).await {
            return Some(memoed);
        }
        let cached = read_resolution(self.shared.as_ref(), &shared_resolution_key(key)).await?;
        let _ = self
            .resolutions
            .set(
                key,
                serde_json::to_string(&cached).unwrap_or_default(),
                RESOLUTION_MEMO_TTL,
            )
            .await;
        Some(cached)
    }

    pub(super) async fn remember(&self, key: &str, resolution: &ServiceResolution) {
        let json = serde_json::to_string(resolution).unwrap_or_default();
        let _ = self
            .resolutions
            .set(key, json.clone(), RESOLUTION_MEMO_TTL)
            .await;
        let _ = self
            .shared
            .set(
                &shared_resolution_key(key),
                json,
                SERVICE_RESOLUTION_CACHE_TTL,
            )
            .await;
    }
}

pub(crate) fn truncate_utf16(input: &str, max_units: usize) -> String {
    let mut units = 0usize;
    let mut end_byte = 0usize;
    for (idx, ch) in input.char_indices() {
        let len16 = ch.len_utf16();
        if units + len16 > max_units {
            break;
        }
        units += len16;
        end_byte = idx + ch.len_utf8();
    }
    input[..end_byte].to_string()
}

/// The shared cache's key of a resolution (`GlobalCache`'s `<namespace>-<key>`).
pub(super) fn shared_resolution_key(key: &str) -> String {
    format!("{SERVICE_RESOLUTION_CACHE_NAMESPACE}-{key}")
}

/// A resolution `cache` holds under `key`; one it cannot read, or that names no service,
/// is none.
pub(super) async fn read_resolution(
    cache: &dyn CacheBackend,
    key: &str,
) -> Option<ServiceResolution> {
    let json = cache.get(key).await.ok().flatten()?;
    serde_json::from_str::<ServiceResolution>(&json)
        .ok()
        .filter(|resolution| !resolution.service_id.is_empty())
}

/// The kind of RUM client a resource says it is from, as Node's `getRumClientKindOfResource`
/// reads it: the kind a public key's batch is stamped with; else a browser, for a resource
/// with a browser's platform, language or brands; else a mobile app, for one with a device's
/// id or model, or a device's make on a resource with no host's identity. A device of an IoT
/// fleet is told by the same attributes, and by its fleet's name: it is no mobile app.
pub fn rum_client_kind_of_resource(attributes: &[KeyValue]) -> Option<RumClientKind> {
    match string_attribute(attributes, RUM_CLIENT_KIND_RESOURCE_ATTRIBUTE) {
        Some("mobile") => return Some(RumClientKind::Mobile),
        Some("browser") => return Some(RumClientKind::Browser),
        _ => {}
    }
    let names = |key: &str| string_attribute(attributes, key).is_some();
    if names("browser.platform")
        || names("browser.language")
        || names_any_text(attributes, "browser.brands")
    {
        return Some(RumClientKind::Browser);
    }
    if discovery::iot_fleet_name(attributes).is_some() {
        return None;
    }
    if names("device.id") || names("device.model.identifier") {
        return Some(RumClientKind::Mobile);
    }
    let has_host_identity = names("host.name") || names("k8s.node.name") || names("host.id");
    if names("device.manufacturer") && !has_host_identity {
        return Some(RumClientKind::Mobile);
    }
    None
}

/// The key of a fence, in the shared cache and in this process's.
fn fence_key(scope: &str, entity_id: &str, subscope: Option<&str>) -> String {
    let entity_id = in_a_key(entity_id);
    match subscope {
        Some(sub) => format!("otel-maintenance-fence-{scope}:{entity_id}:{sub}"),
        None => format!("otel-maintenance-fence-{scope}:{entity_id}"),
    }
}

/// The first text value of `key` that is not white space alone, trimmed (Node's
/// `getStringAttribute`).
pub(super) fn string_attribute<'a>(attributes: &'a [KeyValue], key: &str) -> Option<&'a str> {
    attributes.iter().find_map(|kv| match &kv.value {
        AnyValue::String(text) if kv.key == key && !js_trim(text).is_empty() => Some(js_trim(text)),
        _ => None,
    })
}

/// Whether `key` holds text that is not white space alone, on its own or in a list (Node's
/// `getStringArrayAttribute` finding any).
pub(super) fn names_any_text(attributes: &[KeyValue], key: &str) -> bool {
    let is_text =
        |value: &AnyValue| matches!(value, AnyValue::String(text) if !js_trim(text).is_empty());
    attributes
        .iter()
        .filter(|kv| kv.key == key)
        .any(|kv| match &kv.value {
            AnyValue::Array(values) => values.iter().any(is_text),
            value => is_text(value),
        })
}

/// Node's `normalizeDockerContainerName`: the name trimmed, less one leading `/`, and less a
/// trailing `-<digits>` or `_<digits>` replica number when something is left before it.
pub(super) fn normalize_container_name(name: &str) -> String {
    let trimmed = js_trim(name);
    let without_slash = trimmed.strip_prefix('/').unwrap_or(trimmed);
    let digits = without_slash
        .bytes()
        .rev()
        .take_while(u8::is_ascii_digit)
        .count();
    let head = &without_slash[..without_slash.len() - digits];
    // `^(.+)[-_](\d+)$`: `.` matches no line terminator.
    match head.strip_suffix(|c: char| c == '-' || c == '_') {
        Some(stem)
            if digits > 0
                && !stem.is_empty()
                && !stem.contains(&['\n', '\r', '\u{2028}', '\u{2029}'][..]) =>
        {
            stem.to_string()
        }
        _ => without_slash.to_string(),
    }
}

pub(super) fn non_empty(text: String) -> Option<String> {
    (!text.is_empty()).then_some(text)
}

/// The name as Node compares names: lower-cased, then trimmed.
pub(crate) fn same_text(name: &str) -> String {
    js_trim(&name.to_lowercase()).to_string()
}

/// JavaScript's `trim()`: Unicode's white space less U+0085, and U+FEFF.
pub(super) fn js_trim(text: &str) -> &str {
    ou_config::js::trim(text)
}

/// A service's name as its row keeps it: without the white space round it, with which it would
/// not be found again, without a null character, which PostgreSQL cannot hold, and no longer than
/// its column.
pub(super) fn service_name_as_kept(service_name: &str) -> String {
    let name = ou_db_pg::strip_nul(service_name);
    let name = truncate_utf16(js_trim(&name), SERVICE_NAME_MAX_LENGTH);
    js_trim(&name).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use async_trait::async_trait;
    use ou_cache::LocalCacheBackend;
    use parking_lot::Mutex;

    type AttachedLabels = (String, NonServiceResourceKind, String, Vec<String>);

    #[derive(Default)]
    struct LabelCaptureStore {
        attached: Mutex<Vec<AttachedLabels>>,
    }

    #[async_trait]
    impl TelemetryServiceStore for LabelCaptureStore {
        async fn find_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
            Ok(None)
        }

        async fn create_service(
            &self,
            _project_id: &str,
            _service_name: &str,
        ) -> Result<ServiceResolution, ServiceResolutionError> {
            Err(ServiceResolutionError::Store("unused".to_string()))
        }

        async fn attach_resource_labels(
            &self,
            project_id: &str,
            kind: NonServiceResourceKind,
            resource_id: &str,
            labels: &[String],
        ) {
            self.attached.lock().push((
                project_id.to_string(),
                kind,
                resource_id.to_string(),
                labels.to_vec(),
            ));
        }
    }

    #[tokio::test]
    async fn touch_discovered_resource_labels_skips_empty_and_fences_repeats() {
        let store = Arc::new(LabelCaptureStore::default());
        let resolver = TelemetryServiceResolver::new(
            Arc::clone(&store) as Arc<dyn TelemetryServiceStore>,
            Arc::new(LocalCacheBackend::new(32)),
        );

        // Empty labels list is a no-op (does not even claim fence)
        resolver
            .touch_discovered_resource_labels("proj-1", NonServiceResourceKind::Host, "host-1", &[])
            .await;
        assert!(store.attached.lock().is_empty());

        // First non-empty call attaches labels; second call within fence window is skipped
        let labels = vec!["env:prod".to_string(), "tier:web".to_string()];
        resolver
            .touch_discovered_resource_labels(
                "proj-1",
                NonServiceResourceKind::Host,
                "host-1",
                &labels,
            )
            .await;
        resolver
            .touch_discovered_resource_labels(
                "proj-1",
                NonServiceResourceKind::Host,
                "host-1",
                &labels,
            )
            .await;
        let recorded = store.attached.lock();
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0, "proj-1");
        assert_eq!(recorded[0].2, "host-1");
        assert_eq!(recorded[0].3, labels);
    }
}
