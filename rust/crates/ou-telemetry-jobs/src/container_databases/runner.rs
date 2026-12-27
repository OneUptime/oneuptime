//! Per-parent container database discovery runner and PostgreSQL upsert loop.

use super::*;
use ou_runtime::job_failures::one_failed;

/// What one run works with.
pub(super) struct Run<'a> {
    pub(super) deps: &'a ExecutorDeps,
    pub(super) writes: DatabaseServerWrites<'a>,
    pub(super) settings: WorkloadSettings,
    pub(super) auto_create_budget: i64,
    pub(super) budget: AutoCreateBudget,
    pub(super) stats: DiscoveryStats,
    pub(super) cluster_count_memo: HashMap<Uuid, bool>,
    pub(super) run_salt: String,
}

/// A workload as discovery found it, before the budget is asked.
pub(super) struct Upsert<'a> {
    project_id: Uuid,
    workload_identifier: String,
    system: &'a str,
    display_name: String,
    source: WorkloadSource,
    aliases: Vec<String>,
    member_keys: Vec<String>,
    instance_count: i64,
    version: Option<&'a str>,
    kubernetes_cluster_id: Option<Uuid>,
    kubernetes_namespace: Option<&'a str>,
    workload_kind: &'a str,
    workload_name: &'a str,
    docker_host_id: Option<Uuid>,
    podman_host_id: Option<Uuid>,
}

/// The settings the workload path reads (`getCollectorSilenceCutoff`, `getAutoArchiveDays`).
pub fn workload_settings(env: &ou_config::EnvSource) -> WorkloadSettings {
    let mut warnings = Vec::new();
    let stale = env
        .parse_int(
            "DATABASE_SERVER_COLLECTOR_STALE_MINUTES",
            DEFAULT_COLLECTOR_STALE_MINUTES,
            None,
            None,
            &mut warnings,
        )
        .max(MIN_COLLECTOR_STALE_MINUTES);
    let archive_days = env
        .parse_int(
            "DATABASE_SERVER_AUTO_ARCHIVE_DAYS",
            DEFAULT_AUTO_ARCHIVE_DAYS,
            None,
            None,
            &mut warnings,
        )
        .max(MIN_AUTO_ARCHIVE_DAYS);
    for warning in warnings {
        tracing::warn!("{}: {}", warning.key, warning.message);
    }
    WorkloadSettings {
        collector_silence_minutes: stale + COLLECTOR_HEARTBEAT_LAG_MINUTES,
        auto_archive_days: archive_days,
    }
}

pub(super) fn millis(time: Option<DateTime<Utc>>) -> Option<i64> {
    time.map(|time| time.timestamp_millis())
}

impl Run<'_> {
    /// `upsertWorkload`: looked up without permission to create; only a miss its evidence allows
    /// asks the budget, and only a budget that allows it creates.
    async fn upsert_workload(&mut self, upsert: &Upsert<'_>, may_create: bool) {
        let mut data = WorkloadDatabase {
            project_id: upsert.project_id,
            workload_identifier: &upsert.workload_identifier,
            db_system: upsert.system,
            display_name: &upsert.display_name,
            discovery_source: upsert.source,
            aliases: &upsert.aliases,
            member_keys_seen_now: &upsert.member_keys,
            instance_count: upsert.instance_count,
            db_version: upsert.version,
            kubernetes_cluster_id: upsert.kubernetes_cluster_id,
            kubernetes_namespace: upsert.kubernetes_namespace,
            workload_kind: upsert.workload_kind,
            workload_name: upsert.workload_name,
            docker_host_id: upsert.docker_host_id,
            podman_host_id: upsert.podman_host_id,
            allow_create: false,
            settings: self.settings,
        };
        if self
            .writes
            .upsert_workload_database(&data, Utc::now())
            .await
            .is_some()
        {
            self.stats.databases += 1;
            return;
        }
        if !may_create {
            self.stats.deferred += 1;
            return;
        }
        if !self
            .budget
            .allows_create(&self.deps.pool, upsert.project_id, self.auto_create_budget)
            .await
        {
            self.stats.over_budget += 1;
            return;
        }
        data.allow_create = true;
        if self
            .writes
            .upsert_workload_database(&data, Utc::now())
            .await
            .is_some()
        {
            self.budget.record_create(upsert.project_id);
            self.stats.databases += 1;
            self.stats.created += 1;
        }
    }

    /// `zeroUnseenWorkloads`: a fully read parent's rows whose workload it no longer runs have
    /// their instance count set to 0 - only the count: their `lastSeenAt` keeps aging.
    async fn zero_unseen_workloads(
        &mut self,
        parent: &DiscoveryParent,
        seen: &HashSet<String>,
    ) -> Result<(), sqlx::Error> {
        let sql = format!(
            r#"SELECT _id, "workloadIdentifier", "instanceCount" FROM "DatabaseServer"
               WHERE "projectId" = $1 AND "{column}" = $2 AND "workloadIdentifier" IS NOT NULL
                 AND "instanceCount" > 0 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC, _id ASC
               LIMIT $3"#,
            column = parent.platform.database_parent_column()
        );
        let rows: Vec<WorkloadCountRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
            .bind(parent.project_id)
            .bind(parent.id)
            .bind(MAX_WORKLOAD_ROWS_PER_PARENT)
            .fetch_all(&self.deps.pool)
            .await?;
        for (id, identifier, count) in rows {
            let identifier = js_trim(identifier.as_deref().unwrap_or("")).to_string();
            let Some(count) = count else {
                continue;
            };
            if identifier.is_empty() || seen.contains(&identifier) {
                continue;
            }
            // A run writing the workload meanwhile wins.
            match sqlx::query(
                r#"UPDATE "DatabaseServer" SET "instanceCount" = 0, "updatedAt" = CURRENT_TIMESTAMP
                   WHERE _id = $1 AND "instanceCount" IS NOT DISTINCT FROM $2"#,
            )
            .bind(id)
            .bind(count)
            .execute(&self.deps.pool)
            .await
            {
                Ok(done) if done.rows_affected() > 0 => self.stats.scaled_to_zero += 1,
                Ok(_) => {}
                Err(error) => {
                    tracing::error!(
                    "{JOB_NAME}: resetting the instance count of database {id} ({identifier}) failed for {}: {error}",
                    parent_label(parent)
                );
                    one_failed("databases", &error);
                }
            }
        }
        Ok(())
    }

    /// `projectHasExactlyOneCluster`: aliases drop their `@cluster` only in a project of one
    /// cluster; a count that cannot be read keeps them qualified.
    async fn project_has_exactly_one_cluster(&mut self, project_id: Uuid) -> bool {
        if let Some(known) = self.cluster_count_memo.get(&project_id) {
            return *known;
        }
        let exactly_one = match sqlx::query_scalar::<_, i64>(
            r#"SELECT COUNT(*) FROM "KubernetesCluster" WHERE "projectId" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(project_id)
        .fetch_one(&self.deps.pool)
        .await
        {
            Ok(count) => count == 1,
            Err(error) => {
                tracing::error!(
                    "{JOB_NAME}: counting Kubernetes clusters failed for project {project_id}; using cluster-qualified aliases only: {error}"
                );
                false
            }
        };
        self.cluster_count_memo.insert(project_id, exactly_one);
        exactly_one
    }

    /// `discoverKubernetesCluster`.
    pub(super) async fn discover_kubernetes_cluster(
        &mut self,
        parent: &DiscoveryParent,
    ) -> Result<(), sqlx::Error> {
        let cluster_label = parent_label(parent);
        let Some((pods, headless, container_images, images_truncated, pods_truncated)) = self
            .load_kubernetes_cluster_inventory(parent.project_id, parent.id, &cluster_label)
            .await?
        else {
            return Ok(());
        };

        let seen = self
            .upsert_kubernetes_database_groups(
                parent,
                &cluster_label,
                &pods,
                &headless,
                &container_images,
            )
            .await;

        // A partial view cannot tell a workload that scaled to zero from one it skipped.
        if images_truncated || pods_truncated {
            return Ok(());
        }
        self.zero_unseen_workloads(parent, &seen).await
    }

    #[allow(clippy::type_complexity)]
    async fn load_kubernetes_cluster_inventory(
        &self,
        project_id: Uuid,
        cluster_id: Uuid,
        cluster_label: &str,
    ) -> Result<
        Option<(
            Vec<KubernetesPodRow>,
            HashMap<String, Map<String, Value>>,
            HashMap<String, Vec<(String, String)>>,
            bool,
            bool,
        )>,
        sqlx::Error,
    > {
        let pool = &self.deps.pool;

        // `loadPodInventoryState`: no pod inventory at all proves nothing.
        let inventory = sqlx::query(POD_INVENTORY_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .fetch_optional(pool)
            .await?;
        let pod_count: i32 = inventory
            .as_ref()
            .and_then(|row| row.try_get::<Option<i32>, _>("podCount").ok().flatten())
            .unwrap_or(0);
        let newest: Option<i64> = millis(
            inventory
                .as_ref()
                .and_then(|row| row.try_get("newestSeenAt").ok().flatten()),
        );
        if pod_count == 0 {
            return Ok(None);
        }

        // `loadDatabaseImages`.
        let images: Vec<Option<String>> = sqlx::query_scalar(DISTINCT_CONTAINER_IMAGES_SQL)
            .bind(project_id)
            .bind(cluster_id)
            .bind(MAX_DISTINCT_IMAGES_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
        let images_truncated =
            i64::try_from(images.len()).unwrap_or(i64::MAX) >= MAX_DISTINCT_IMAGES_PER_CLUSTER;
        if images_truncated {
            tracing::warn!(
                "{JOB_NAME}: {cluster_label} runs at least {MAX_DISTINCT_IMAGES_PER_CLUSTER} distinct container images; images beyond them were not classified this run"
            );
        }
        let database_images: Vec<String> = images
            .into_iter()
            .flatten()
            .map(|image| js_trim(&image).to_string())
            .filter(|image| {
                !image.is_empty()
                    && matches!(
                        classify_image(Some(image)),
                        ImageClassification::Database { .. }
                    )
            })
            .collect();

        // `loadCandidatePods`.
        let known_words: Vec<&str> = container_command_known_words().to_vec();
        let chart_names: Vec<String> = database_workload_name_label_values().to_vec();
        let operator_keys: Vec<&str> = DATABASE_OPERATOR_LABEL_KEYS.to_vec();
        let rows = sqlx::query(sqlx::AssertSqlSafe(candidate_pods_sql()))
            .bind(project_id)
            .bind(cluster_id)
            .bind(&operator_keys)
            .bind(&chart_names)
            .bind(&database_images)
            .bind(&self.run_salt)
            .bind(MAX_CANDIDATE_PODS_PER_CLUSTER)
            .bind(&known_words)
            .fetch_all(pool)
            .await?;
        let pods_truncated =
            i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CANDIDATE_PODS_PER_CLUSTER;
        if pods_truncated {
            tracing::warn!(
                "{JOB_NAME}: {cluster_label} has at least {MAX_CANDIDATE_PODS_PER_CLUSTER} pods that could be databases; {MAX_CANDIDATE_PODS_PER_CLUSTER} were classified this run (a different share of namespaces each run)"
            );
        }
        // Pods deleted since the last snapshot are not members any more.
        let pods: Vec<KubernetesPodRow> = rows
            .iter()
            .map(|row| KubernetesPodRow {
                namespace_key: row
                    .try_get::<Option<String>, _>("namespaceKey")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                name: row
                    .try_get::<Option<String>, _>("name")
                    .ok()
                    .flatten()
                    .unwrap_or_default(),
                phase: row.try_get("phase").ok().flatten(),
                labels: row
                    .try_get::<Option<Value>, _>("labels")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                owner_references: row
                    .try_get::<Option<Value>, _>("ownerReferences")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                containers: row
                    .try_get::<Option<Value>, _>("containers")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                ready_condition: row
                    .try_get::<Option<Value>, _>("readyCondition")
                    .ok()
                    .flatten()
                    .unwrap_or(Value::Null),
                timing: MemberTiming {
                    last_seen_at: millis(row.try_get("lastSeenAt").ok().flatten()),
                    resource_creation_timestamp: millis(
                        row.try_get("resourceCreationTimestamp").ok().flatten(),
                    ),
                    created_at: millis(row.try_get("createdAt").ok().flatten()),
                },
            })
            .filter(|pod| {
                !js_trim(&pod.name).is_empty() && is_fresh_member(pod.timing.last_seen_at, newest)
            })
            .collect();

        // `loadHeadlessServiceNames`: a StatefulSet's name -> its `spec.serviceName`, by namespace.
        let mut stateful_set_names: Vec<String> = Vec::new();
        for name in pods.iter().flat_map(stateful_set_owner_names) {
            if !stateful_set_names.contains(&name) {
                stateful_set_names.push(name);
            }
        }
        let mut headless: HashMap<String, Map<String, Value>> = HashMap::new();
        if !stateful_set_names.is_empty() {
            let stateful_sets: Vec<StatefulSetRow> = sqlx::query_as(
                r#"SELECT name, "namespaceKey", spec FROM "KubernetesResource"
                       WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                         AND kind = 'StatefulSet' AND name = ANY($3::text[])
                         AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC, _id ASC
                       LIMIT $4"#,
            )
            .bind(project_id)
            .bind(cluster_id)
            .bind(&stateful_set_names)
            .bind(MAX_STATEFULSETS_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
            if i64::try_from(stateful_sets.len()).unwrap_or(i64::MAX)
                >= MAX_STATEFULSETS_PER_CLUSTER
            {
                tracing::warn!(
                    "{JOB_NAME}: {cluster_label} has at least {MAX_STATEFULSETS_PER_CLUSTER} StatefulSets owning database pods; headless Service names beyond them were not read this run"
                );
            }
            for (name, namespace, spec) in stateful_sets {
                let name = js_trim(name.as_deref().unwrap_or("")).to_string();
                let service = spec
                    .as_ref()
                    .filter(|spec| spec.is_object())
                    .map(|spec| read_text(spec.get("serviceName")))
                    .unwrap_or_default();
                if name.is_empty() || service.is_empty() {
                    continue;
                }
                let namespace = js_trim(namespace.as_deref().unwrap_or("")).to_string();
                headless
                    .entry(namespace)
                    .or_default()
                    .insert(name, Value::String(service));
            }
        }

        // `loadContainerImages`: the images of the pods whose spec lacks them.
        let mut pods_missing_images: Vec<String> = Vec::new();
        for pod in pods.iter().filter(|pod| is_missing_images(pod)) {
            let name = js_trim(&pod.name).to_string();
            if !pods_missing_images.contains(&name) {
                pods_missing_images.push(name);
            }
        }
        let mut container_images: HashMap<String, Vec<(String, String)>> = HashMap::new();
        if !pods_missing_images.is_empty() {
            let rows: Vec<ContainerImageRow> = sqlx::query_as(
                r#"SELECT "podNamespaceKey", "podName", name, image FROM "KubernetesContainer"
                       WHERE "projectId" = $1 AND "kubernetesClusterId" = $2
                         AND "podName" = ANY($3::text[]) AND "deletedAt" IS NULL
                       ORDER BY "createdAt" DESC, _id ASC
                       LIMIT $4"#,
            )
            .bind(project_id)
            .bind(cluster_id)
            .bind(&pods_missing_images)
            .bind(MAX_CONTAINER_ROWS_PER_CLUSTER)
            .fetch_all(pool)
            .await?;
            if i64::try_from(rows.len()).unwrap_or(i64::MAX) >= MAX_CONTAINER_ROWS_PER_CLUSTER {
                tracing::warn!(
                    "{JOB_NAME}: {cluster_label} has at least {MAX_CONTAINER_ROWS_PER_CLUSTER} container rows for pods without images in their spec; the rest were not read this run"
                );
            }
            for (namespace, pod_name, name, image) in rows {
                let text =
                    |value: &Option<String>| js_trim(value.as_deref().unwrap_or("")).to_string();
                let (pod_name, name, image) = (text(&pod_name), text(&name), text(&image));
                if pod_name.is_empty() || name.is_empty() || image.is_empty() {
                    continue;
                }
                container_images
                    .entry(pod_key(&text(&namespace), &pod_name))
                    .or_default()
                    .push((name, image));
            }
        }

        Ok(Some((
            pods,
            headless,
            container_images,
            images_truncated,
            pods_truncated,
        )))
    }

    async fn upsert_kubernetes_database_groups(
        &mut self,
        parent: &DiscoveryParent,
        cluster_label: &str,
        pods: &[KubernetesPodRow],
        headless: &HashMap<String, Map<String, Value>>,
        container_images: &HashMap<String, Vec<(String, String)>>,
    ) -> HashSet<String> {
        let (project_id, cluster_id) = (parent.project_id, parent.id);
        let cluster_identifier = parent.identifier.as_str();
        let mut pods_by_key: HashMap<String, &KubernetesPodRow> = HashMap::new();
        for pod in pods {
            pods_by_key.insert(
                pod_key(js_trim(&pod.namespace_key), js_trim(&pod.name)),
                pod,
            );
        }

        let mut candidates: Vec<KubernetesDatabaseCandidate> = Vec::new();
        let mut poolers: Vec<KubernetesPoolerService> = Vec::new();
        let mut database_container_by_pod: HashMap<String, String> = HashMap::new();
        let no_images: Vec<(String, String)> = Vec::new();
        let no_names = Map::new();
        for pod in pods {
            let namespace = js_trim(&pod.namespace_key);
            let images = container_images
                .get(&pod_key(namespace, js_trim(&pod.name)))
                .unwrap_or(&no_images);
            let Some(pod_like) = to_kubernetes_pod_like(pod, images) else {
                continue;
            };
            let names = headless.get(namespace).unwrap_or(&no_names);
            if let Some(candidate) = classify_kubernetes_pod(&pod_like, Some(names)) {
                database_container_by_pod.insert(
                    pod_key(&candidate.namespace, &candidate.pod_name),
                    candidate.container_name.clone(),
                );
                candidates.push(candidate);
                continue;
            }
            if let Some(pooler) = classify_kubernetes_pooler_pod(&pod_like) {
                poolers.push(pooler);
            }
        }

        let all_groups: Vec<KubernetesDatabaseGroup> =
            attach_pooler_services(group_kubernetes_database_candidates(&candidates), &poolers);
        let identifier_of = |group: &KubernetesDatabaseGroup| {
            workload_identifier(
                &group.system,
                &Workload {
                    platform: "kubernetes",
                    parent_name: cluster_identifier,
                    namespace: Some(&group.namespace),
                    workload_kind: Some(&group.workload_kind),
                    workload_name: &group.workload_name,
                },
            )
        };
        let seen: HashSet<String> = all_groups.iter().map(identifier_of).collect();
        let groups = cap_groups(all_groups, identifier_of, cluster_label, &self.run_salt);
        let include_unqualified = if groups.is_empty() {
            false
        } else {
            self.project_has_exactly_one_cluster(project_id).await
        };
        let project_text = project_id.to_string();
        for group in &groups {
            let members: Vec<&KubernetesPodRow> = group
                .pod_names
                .iter()
                .filter_map(|pod_name| {
                    pods_by_key
                        .get(&pod_key(&group.namespace, pod_name))
                        .copied()
                })
                .collect();
            let database_container_of = |member: &KubernetesPodRow| {
                database_container_by_pod
                    .get(&pod_key(&group.namespace, js_trim(&member.name)))
                    .cloned()
                    .unwrap_or_default()
            };
            let running: Vec<&KubernetesPodRow> = members
                .iter()
                .copied()
                .filter(|member| {
                    is_running_kubernetes_member(member, &database_container_of(member))
                })
                .collect();
            let mut member_keys: Vec<String> = group
                .pod_names
                .iter()
                .map(|pod_name| {
                    key_for_kubernetes_pod(
                        &project_text,
                        cluster_identifier,
                        &group.namespace,
                        pod_name,
                    )
                })
                .collect();
            // Deployment-scoped telemetry, whatever identity the database got.
            for (kind, name) in &group.owner_workloads {
                if kind == "Deployment" {
                    member_keys.push(key_for_kubernetes_deployment(
                        &project_text,
                        cluster_identifier,
                        &group.namespace,
                        name,
                    ));
                }
            }
            let may_create = running.iter().any(|member| {
                has_proven_lifetime(&kubernetes_member_timing(
                    member,
                    &database_container_of(member),
                ))
            });
            let upsert = Upsert {
                project_id,
                workload_identifier: identifier_of(group),
                system: &group.system,
                display_name: server_display_name(
                    &group.system,
                    Named::Workload {
                        name: &group.workload_name,
                        namespace: Some(&group.namespace),
                    },
                ),
                source: WorkloadSource::Kubernetes,
                aliases: kubernetes_aliases(
                    &group.system,
                    &KubernetesNames {
                        namespace: group.namespace.clone(),
                        cluster_name: cluster_identifier.to_string(),
                        service_names: group.service_names.clone(),
                        pod_service_names: group.pod_service_names.clone(),
                        ports: group.ports.clone(),
                        include_unqualified,
                    },
                ),
                member_keys,
                instance_count: i64::try_from(running.len()).unwrap_or(i64::MAX),
                version: group
                    .version
                    .as_deref()
                    .filter(|version| !version.is_empty()),
                kubernetes_cluster_id: Some(cluster_id),
                kubernetes_namespace: Some(group.namespace.as_str())
                    .filter(|namespace| !namespace.is_empty()),
                workload_kind: &group.workload_kind,
                workload_name: &group.workload_name,
                docker_host_id: None,
                podman_host_id: None,
            };
            self.upsert_workload(&upsert, may_create).await;
        }
        seen
    }

    /// `loadContainerRows`: a host's containers that are not stopped, paged by name; whether the
    /// cap cut them short comes with them.
    async fn load_container_rows(
        &self,
        parent: &DiscoveryParent,
    ) -> Result<(Vec<ContainerRow>, bool), sqlx::Error> {
        let (table, column) = match parent.platform {
            DiscoveryPlatform::Podman => ("PodmanResource", "podmanHostId"),
            _ => ("DockerResource", "dockerHostId"),
        };
        let sql = format!(
            r#"SELECT name, "containerId", "imageName", state, labels, "lastSeenAt",
                      "resourceCreationTimestamp", "createdAt"
               FROM "{table}"
               WHERE "projectId" = $1 AND "{column}" = $2 AND kind = 'Container'
                 AND (state NOT IN ('exited', 'dead', 'created')) AND "deletedAt" IS NULL
               ORDER BY name ASC, _id ASC
               OFFSET $3 LIMIT $4"#
        );
        let mut rows: Vec<ContainerRow> = Vec::new();
        let mut skip: i64 = 0;
        loop {
            let page = sqlx::query(sqlx::AssertSqlSafe(sql.clone()))
                .bind(parent.project_id)
                .bind(parent.id)
                .bind(skip)
                .bind(CONTAINER_PAGE_SIZE)
                .fetch_all(&self.deps.pool)
                .await?;
            let count = i64::try_from(page.len()).unwrap_or(i64::MAX);
            for row in page {
                rows.push(ContainerRow {
                    name: row
                        .try_get::<Option<String>, _>("name")
                        .ok()
                        .flatten()
                        .unwrap_or_default(),
                    container_id: row.try_get("containerId").ok().flatten(),
                    image_name: row.try_get("imageName").ok().flatten(),
                    state: row.try_get("state").ok().flatten(),
                    labels: row
                        .try_get::<Option<Value>, _>("labels")
                        .ok()
                        .flatten()
                        .unwrap_or(Value::Null),
                    timing: MemberTiming {
                        last_seen_at: millis(row.try_get("lastSeenAt").ok().flatten()),
                        resource_creation_timestamp: millis(
                            row.try_get("resourceCreationTimestamp").ok().flatten(),
                        ),
                        created_at: millis(row.try_get("createdAt").ok().flatten()),
                    },
                });
            }
            if count < CONTAINER_PAGE_SIZE {
                return Ok((rows, false));
            }
            if skip + CONTAINER_PAGE_SIZE >= MAX_CONTAINERS_PER_HOST {
                tracing::warn!(
                    "{JOB_NAME}: {} has at least {MAX_CONTAINERS_PER_HOST} containers that are not stopped; only the first {MAX_CONTAINERS_PER_HOST} were classified this run",
                    parent_label(parent)
                );
                return Ok((rows, true));
            }
            skip += CONTAINER_PAGE_SIZE;
        }
    }

    /// `discoverContainerHost`.
    pub(super) async fn discover_container_host(
        &mut self,
        parent: &DiscoveryParent,
    ) -> Result<(), sqlx::Error> {
        let platform = parent.platform;
        let host_label = parent_label(parent);
        let (rows, truncated) = self.load_container_rows(parent).await?;
        // Nothing inventoried at all proves nothing about the databases.
        if rows.is_empty() {
            return Ok(());
        }
        // Nor does an inventory the host stopped refreshing, judged against now.
        let now = Utc::now().timestamp_millis();
        if let Some(newest) = newest_seen_at(rows.iter().map(|row| &row.timing)) {
            if now - newest > STALE_HOST_INVENTORY_MS {
                tracing::debug!(
                    "{JOB_NAME}: {host_label} has not refreshed its container inventory for {} min; its databases are left as they are this run",
                    (now - newest + 30_000) / 60_000
                );
                return Ok(());
            }
        }
        let host_identifier = parent.identifier.as_str();
        let identifier_of = |group: &ContainerDatabaseGroup| {
            workload_identifier(
                &group.system,
                &Workload {
                    platform: platform.as_str(),
                    parent_name: host_identifier,
                    namespace: None,
                    workload_kind: None,
                    workload_name: &group.workload_name,
                },
            )
        };
        let all_groups = group_container_databases(&rows);
        let seen: HashSet<String> = all_groups.iter().map(identifier_of).collect();
        let groups = cap_groups(all_groups, identifier_of, &host_label, &self.run_salt);
        let project_text = parent.project_id.to_string();
        for group in &groups {
            let upsert = Upsert {
                project_id: parent.project_id,
                workload_identifier: identifier_of(group),
                system: &group.system,
                display_name: server_display_name(
                    &group.system,
                    Named::Workload {
                        name: &group.workload_name,
                        namespace: None,
                    },
                ),
                source: if platform == DiscoveryPlatform::Podman {
                    WorkloadSource::Podman
                } else {
                    WorkloadSource::Docker
                },
                aliases: Vec::new(),
                member_keys: group
                    .container_ids
                    .iter()
                    .map(|id| key_for_container(&project_text, id))
                    .collect(),
                instance_count: group.instance_count,
                version: group
                    .version
                    .as_deref()
                    .filter(|version| !version.is_empty()),
                kubernetes_cluster_id: None,
                kubernetes_namespace: None,
                workload_kind: group.workload_kind.as_str(),
                workload_name: &group.workload_name,
                docker_host_id: (platform != DiscoveryPlatform::Podman).then_some(parent.id),
                podman_host_id: (platform == DiscoveryPlatform::Podman).then_some(parent.id),
            };
            self.upsert_workload(&upsert, group.may_create).await;
        }
        if truncated {
            return Ok(());
        }
        self.zero_unseen_workloads(parent, &seen).await
    }
}
