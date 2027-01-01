use super::*;
use ou_db_pg::announce_insert;
use ou_model_hooks::owner_feeds::record_automatic_assignments_in;
use sqlx::postgres::PgArguments;
use sqlx::query::QueryAs;

/// The `Service` (and non-service resource) store in OneUptime's Postgres database.
#[derive(Clone)]
pub struct PgTelemetryServiceStore {
    pool: PgPool,
    pg_service: Arc<PgService>,
    valkey: Option<Arc<ValkeyCacheBackend>>,
    /// Where the dashboard is, for the links of a new resource's feed line; read from the
    /// server's settings when the first one is written, where none was given.
    dashboard_url: Option<DashboardUrl>,
    /// The databases discovery may create for a project
    /// (`DATABASE_SERVER_AUTO_CREATE_BUDGET`).
    database_server_budget: Arc<AutoCreateBudget>,
    /// The databases' lookups that found no row and could make none, and the databases whose
    /// rows this process looked at again lately: each remembered a minute.
    database_memos: Arc<Mutex<DatabaseMemos>>,
}

/// What this process remembers of its databases' lookups for a minute.
pub(super) struct DatabaseMemos {
    /// `unresolvedDatabaseServerMemo`: a lookup that found no row and could make none.
    pub(super) unresolved: TtlCache<bool>,
    /// `autoRestoreCheckMemo`: a database whose row a heartbeat looked at again.
    pub(super) reconciled: TtlCache<bool>,
}

impl Default for DatabaseMemos {
    fn default() -> Self {
        Self {
            unresolved: TtlCache::new(UNRESOLVED_DATABASE_MEMO_MAX_ENTRIES),
            reconciled: TtlCache::new(UNRESOLVED_DATABASE_MEMO_MAX_ENTRIES),
        }
    }
}

impl std::fmt::Debug for PgTelemetryServiceStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PgTelemetryServiceStore")
            .field("has_valkey", &self.valkey.is_some())
            .finish_non_exhaustive()
    }
}

impl PgTelemetryServiceStore {
    /// A store over `pool`.
    pub fn new(pool: PgPool) -> Self {
        let pg_service = Arc::new(PgService::new(
            Arc::new(SqlxPgExecutor::new(pool.clone(), None)),
            PgServiceConfig::without_key(),
        ));
        Self {
            pool,
            pg_service,
            valkey: None,
            dashboard_url: None,
            database_server_budget: Arc::new(AutoCreateBudget::default()),
            database_memos: Arc::new(Mutex::new(DatabaseMemos::default())),
        }
    }

    /// The project's service named `service_name`, created when there is none: for whoever
    /// files by a name and has no [`TelemetryServiceResolver`], which remembers what it found.
    pub async fn find_or_create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        match self.find_service(project_id, service_name).await? {
            Some(found) => Ok(found),
            None => self.create_service(project_id, service_name).await,
        }
    }

    /// The project's service named `service_name`, for telemetry that names nothing else of what
    /// sent it and comes past no [`TelemetryServiceResolver`] (`telemetryServiceFromName`): found
    /// or made, seen now, and in the project's inventory.
    pub async fn service_seen_by_name(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let service = self
            .find_or_create_service(project_id, service_name)
            .await?;
        self.touch_service_maintenance(project_id, &service.service_id, &[], &[])
            .await;
        let named = BTreeMap::from([("service.name".to_string(), service_name.to_string())]);
        let entities = extract_registry_entities(
            project_id,
            &named,
            &[],
            SERVICE_ENTITY_TYPE,
            &service.service_id,
            &BTreeMap::new(),
        );
        reconcile_entities_in_pg(&self.pool, project_id, &entities, &[], Utc::now()).await;
        Ok(service)
    }

    /// Links a new resource's feed line to the dashboard at `dashboard_url`.
    pub fn with_dashboard_url(mut self, dashboard_url: DashboardUrl) -> Self {
        self.dashboard_url = Some(dashboard_url);
        self
    }

    /// Where the dashboard is: as given, else as the server's settings say.
    pub(super) fn dashboard_url(&self) -> DashboardUrl {
        self.dashboard_url.clone().unwrap_or_else(|| {
            DashboardUrl::from_env(
                &EnvSource::from_process_env().unwrap_or_else(|_| EnvSource::new()),
            )
        })
    }

    /// What Node's services did when ingest made a resource through them, for the resource `id`
    /// of `table` this store has just made in `project_id` with its own SQL, where no hook runs:
    /// its feed line (`write<Resource>CreatedFeed` with no person), then its project's label and
    /// owner rules (`applyRulesTo<Resource>`). Never fails the ingest.
    pub(super) async fn after_creating(&self, project_id: &str, table: &str, id: &str) {
        let dashboard_url = self.dashboard_url();
        write_discovered_line(&self.pg_service, &dashboard_url, table, id).await;
        apply_rules_to_discovered_resource(&self.pool, table, project_id, id).await;
    }

    /// Whether this process remembers that the database lookup `key` found no row and could
    /// make none.
    pub(super) fn is_unresolved(&self, key: &str) -> bool {
        self.database_memos
            .lock()
            .unresolved
            .get(key, Instant::now())
            .is_some()
    }

    /// Remembers, for a minute, that the database lookup `key` found no row.
    pub(super) fn remember_unresolved(&self, key: &str) {
        self.database_memos.lock().unresolved.set(
            key,
            true,
            UNRESOLVED_DATABASE_MEMO_TTL,
            Instant::now(),
        );
    }

    /// `findLinkedDatabaseServerId`: the row `linked` names, when it is in the project, with
    /// the address its telemetry reported claimed for it (`claimObservedDatabaseEndpoint`).
    /// A row that is not is remembered a minute, per address.
    pub(super) async fn find_linked_database(
        &self,
        writes: &DatabaseServerWrites<'_>,
        project: Uuid,
        report: &DatabaseReport,
        linked: &str,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let memo = format!("{project}:{}", report.cache_identity());
        if self.is_unresolved(&memo) {
            return Ok(None);
        }
        let row = match Uuid::parse_str(linked) {
            Ok(id) => writes.find_row(project, id).await.map_err(store_error)?,
            Err(_) => None,
        };
        let Some(row) = row else {
            self.remember_unresolved(&memo);
            return Ok(None);
        };
        let settled = claim_observed_endpoint(writes, project, &row, report).await;
        Ok(Some(DatabaseFound {
            resolution: resolution_of_database(&row),
            cacheable: settled,
        }))
    }

    /// The resource an AI agent serves, added when the project does not have it yet (Node's
    /// `resolveResource`), as its telemetry would add it. That an agent registers does not say
    /// that the resource reports, so nothing is marked as seen. None for a database that
    /// nobody added and that discovery may not add.
    pub async fn resource_of_ai_agent(
        &self,
        project: Uuid,
        resource: &DiscoveredResource,
    ) -> Result<Option<Uuid>, ServiceResolutionError> {
        let found = match &resource.database {
            Some(report) => {
                let dashboard = self.dashboard_url();
                let writes = DatabaseServerWrites {
                    pool: &self.pool,
                    service: &self.pg_service,
                    dashboard: &dashboard,
                };
                let heartbeat = resource.heartbeat;
                self.find_or_create_database_by_endpoint(&writes, project, report, heartbeat)
                    .await?
                    .map(|found| found.resolution)
            }
            None => {
                let project = project.to_string();
                self.find_or_create_resource(&project, resource).await?
            }
        };
        Ok(found.and_then(|found| Uuid::parse_str(&found.service_id).ok()))
    }

    /// `findOrCreateByEndpoint` with the `collector` source: the row that owns `report`'s
    /// endpoint, the endpoint marked matched and the row told of the sighting (the engine
    /// reported weighed as a collector's, a row discovery archived restored); else, when the
    /// report may make one (a stable address of an engine whose address says which database
    /// it is), the endpoint means one database everywhere and the project's budget allows, a
    /// new row. None, remembered a minute per permission, when neither is there. No collector
    /// sighted a database whose `heartbeat` is only its agent's.
    pub(super) async fn find_or_create_database_by_endpoint(
        &self,
        writes: &DatabaseServerWrites<'_>,
        project: Uuid,
        report: &DatabaseReport,
        heartbeat: Heartbeat,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let is_sighting = heartbeat == Heartbeat::Resource;
        let Some(endpoint) = report
            .endpoint()
            .filter(|endpoint| !endpoint.host.is_empty())
        else {
            return Ok(None);
        };
        let formatted = endpoint.format();
        let resolved = &report.resolved;
        let memo = format!(
            "{project}:{formatted}:{}",
            if resolved.allow_create {
                "create"
            } else {
                "join"
            }
        );
        if self.is_unresolved(&memo) {
            return Ok(None);
        }
        let now = Utc::now();
        if let Some(owner) = writes
            .find_owner(project, &formatted)
            .await
            .map_err(store_error)?
        {
            let row = writes
                .find_row(project, owner.database_server_id)
                .await
                .map_err(store_error)?;
            if is_sighting {
                writes.mark_endpoint_matched(&owner, now).await;
            }
            let Some(row) = row else {
                self.remember_unresolved(&memo);
                return Ok(None);
            };
            if is_sighting {
                writes
                    .record_owner_sighting(&row, &resolved.system, DiscoverySource::Collector, now)
                    .await;
            }
            return Ok(Some(DatabaseFound {
                resolution: resolution_of_database(&row),
                cacheable: true,
            }));
        }
        let system = normalize_engine(&resolved.system);
        let Some(system) =
            system.filter(|_| resolved.allow_create && endpoint.scope() == Scope::Global)
        else {
            self.remember_unresolved(&memo);
            return Ok(None);
        };
        let project_id = project.to_string();
        if !self.allows_database_server(&project_id, &formatted).await {
            self.remember_unresolved(&memo);
            return Ok(None);
        }
        let new = NewDatabaseServer {
            system: &system,
            endpoint,
            display_name: resolved.display_name.as_deref(),
            source: DiscoverySource::Collector,
            collector: is_sighting.then_some(CollectorReport {
                agent_version: report.agent_version.as_deref(),
                db_version: resolved.version.as_deref(),
                by_database_agent: report.by_database_agent,
            }),
        };
        match writes
            .create_row(project, new, now)
            .await
            .map_err(store_error)?
        {
            Some((row, created)) => {
                if created {
                    self.database_server_budget.created(&project_id);
                }
                Ok(Some(DatabaseFound {
                    resolution: resolution_of_database(&row),
                    cacheable: true,
                }))
            }
            None => {
                self.remember_unresolved(&memo);
                Ok(None)
            }
        }
    }

    /// `reconcileAfterHeartbeat`: at most once in ten minutes a database, fleet-wide, its
    /// collector's heartbeat looks at its row again - the engine the receiver or the agent
    /// reported weighed as a collector's evidence, and a row discovery archived restored. A
    /// shared gate that does not answer holds it off: it is looked at in the next window.
    pub(super) async fn reconcile_database(
        &self,
        project_id: &str,
        id: &str,
        reported_system: &str,
    ) {
        {
            let mut memos = self.database_memos.lock();
            let now = Instant::now();
            if memos.reconciled.get(id, now).is_some() {
                return;
            }
            memos
                .reconciled
                .set(id, true, AUTO_RESTORE_CHECK_MEMO_TTL, now);
        }
        let claimed = resource_heartbeat::claim_once(
            &format!("{AUTO_RESTORE_CHECK_CACHE_NAMESPACE}-{id}"),
            Duration::from_secs(with_jitter(AUTO_RESTORE_CHECK_WINDOW_SECONDS)),
        )
        .await;
        if claimed != Some(true) {
            return;
        }
        let (Ok(project), Ok(database_server_id)) =
            (Uuid::parse_str(project_id), Uuid::parse_str(id))
        else {
            return;
        };
        let dashboard = self.dashboard_url();
        let writes = DatabaseServerWrites {
            pool: &self.pool,
            service: &self.pg_service,
            dashboard: &dashboard,
        };
        match writes.find_row(project, database_server_id).await {
            Ok(Some(row)) => {
                if !reported_system.is_empty() {
                    writes
                        .apply_engine_evidence(&row, reported_system, Evidence::Collector)
                        .await;
                }
                writes.restore_if_auto_archived(&row).await;
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(
                "DatabaseServerService: auto-archive check failed for database {id}: {err}"
            ),
        }
    }

    /// Attaches a Valkey backend for distributed metric-catalog fencing and
    /// catalog-generation cache invalidation.
    pub fn with_valkey(mut self, valkey: Option<Arc<ValkeyCacheBackend>>) -> Self {
        self.valkey = valkey;
        self
    }

    /// The row of `kind` found by `identifier`, case aside, as [`FIND_BY_TELEMETRY_NAME_SQL`]
    /// finds a service's, or by the name `as_sent` to the letter: for some letters, as the `İ`,
    /// the small ones in a machine's `identifier` are not those that PostgreSQL makes. A machine
    /// whose row spells its name another way is called `identifier` from now on: that is how its
    /// telemetry names it, and its pages and monitors ask for the name its row has.
    pub(super) async fn find_resource(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        identifier: &str,
        as_sent: &str,
    ) -> Result<Option<ServiceRow>, ServiceResolutionError> {
        let ResourceTable {
            table, identity, ..
        } = kind.table();
        let find = format!(
            r#"SELECT "_id"::text, "retainTelemetryDataForDays", "telemetryRetentionConfig",
                      "{identity}" = $2 AS is_spelled_so
               FROM "{table}"
               WHERE "projectId" = $1::uuid AND "deletedAt" IS NULL
                 AND LOWER("{identity}") IN (LOWER($2), LOWER($3))
                 AND (LOWER("{identity}") = LOWER($2) OR "{identity}" = $3)
               ORDER BY is_spelled_so DESC, "createdAt" ASC LIMIT 1"#
        );
        let found: Option<(String, Option<i32>, Option<Value>, bool)> =
            sqlx::query_as(sqlx::AssertSqlSafe(find))
                .bind(project_id)
                .bind(identifier)
                .bind(as_sent)
                .fetch_optional(&self.pool)
                .await
                .map_err(store_error)?;
        let Some((id, retain, config, is_spelled_so)) = found else {
            return Ok(None);
        };
        if kind.is_a_machine() && !is_spelled_so {
            let spell = format!(
                r#"UPDATE "{table}" SET "{identity}" = $2, "version" = "version" + 1, "updatedAt" = now()
                   WHERE "_id" = $1::uuid"#
            );
            let spelled = sqlx::query(sqlx::AssertSqlSafe(spell))
                .bind(&id)
                .bind(identifier)
                .execute(&self.pool)
                .await;
            if let Err(err) = spelled {
                tracing::warn!("{table} {id} keeps its name in another spelling: {err}");
            }
        }
        Ok(Some((id, retain, config)))
    }

    /// A new row for a resource telemetry named first, created by OneUptime itself.
    pub(super) async fn create_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
        identifier: &str,
    ) -> Result<ServiceRow, sqlx::Error> {
        let kind = resource.kind;
        let ResourceTable {
            table, identity, ..
        } = kind.table();
        let name = truncate_utf16(
            resource.name.as_deref().unwrap_or(identifier),
            SERVICE_NAME_MAX_LENGTH,
        );
        let name = match (kind, uuid::Uuid::parse_str(project_id)) {
            (NonServiceResourceKind::XcpNgPool, Ok(project)) => {
                xcp_ng::unused_name(&self.pool, project, &name, identifier, None).await?
            }
            _ => name,
        };
        let mut columns: Vec<(&str, String)> = vec![
            ("slug", Slug::get_slug(&name, Some(SERVICE_SLUG_MAX_LENGTH))),
            ("name", name),
        ];
        if identity != "name" {
            columns.push((identity, identifier.to_string()));
        }
        columns.extend(
            resource
                .facts
                .iter()
                .chain(&resource.on_create)
                .map(|(column, value)| (*column, clamp_fact(column, value))),
        );
        let seen: &[&str] = match (kind, resource.heartbeat) {
            // Seen once its inventory is read, not when its agent is first heard.
            (NonServiceResourceKind::ProxmoxCluster | NonServiceResourceKind::XcpNgPool, _)
            | (_, Heartbeat::Agent) => &[],
            _ => &["lastSeenAt"],
        };
        let mut query =
            QueryBuilder::<Postgres>::new(format!(r#"INSERT INTO "{table}" ("projectId""#));
        for (column, _) in &columns {
            query.push(format!(r#", "{column}""#));
        }
        for column in seen {
            query.push(format!(r#", "{column}""#));
        }
        if !seen.is_empty() {
            query.push(r#", "otelCollectorStatus""#);
        }
        // `applyNewApplicationDefaults`: on for a new application, though not by the column.
        let sends_product_analytics = kind == NonServiceResourceKind::RumApplication;
        if sends_product_analytics {
            query.push(r#", "isProductAnalyticsEnabled""#);
        }
        query
            .push(r#", "version", "createdByActorType") VALUES ("#)
            .push_bind(project_id)
            .push("::uuid");
        for (_, value) in columns {
            query.push(", ").push_bind(value);
        }
        for _ in seen {
            query.push(", CURRENT_TIMESTAMP");
        }
        if !seen.is_empty() {
            query.push(", 'connected'");
        }
        if sends_product_analytics {
            query.push(", TRUE");
        }
        query.push(
            r#", 1, 'System') RETURNING "_id"::text, "retainTelemetryDataForDays", "telemetryRetentionConfig""#,
        );
        self.insert(project_id, table, query.build_query_as())
            .await?
            .ok_or(sqlx::Error::RowNotFound)
    }

    /// Writes a new resource of `table`, and with it the job that applies its project's rules
    /// where [`Self::after_creating`] does not get to it: the row, unless there is one already.
    async fn insert(
        &self,
        project_id: &str,
        table: &str,
        insert: QueryAs<'_, Postgres, ServiceRow, PgArguments>,
    ) -> Result<Option<ServiceRow>, sqlx::Error> {
        let mut transaction = self.pool.begin().await?;
        let row = insert.fetch_optional(&mut *transaction).await?;
        if let Some((id, ..)) = &row {
            queue_rules_of_discovered_resource(&mut transaction, table, project_id, id).await?;
        }
        transaction.commit().await?;
        Ok(row)
    }

    /// Lets discovery create at most `budget` databases a project
    /// (`DATABASE_SERVER_AUTO_CREATE_BUDGET`; 0 none).
    pub fn with_database_server_budget(mut self, budget: u64) -> Self {
        self.database_server_budget = Arc::new(AutoCreateBudget::new(budget));
        self
    }

    /// Whether a database may be created for `project_id`'s collector
    /// endpoint `endpoint`: not past the project's budget, saying so when it is,
    /// and not when its count cannot be read.
    pub(super) async fn allows_database_server(&self, project_id: &str, endpoint: &str) -> bool {
        match self
            .database_server_budget
            .allows(&self.pool, project_id)
            .await
        {
            Ok(true) => true,
            Ok(false) => {
                self.database_server_budget
                    .say_reached(project_id, endpoint);
                false
            }
            Err(err) => {
                tracing::error!(
                    project_id,
                    error = %err,
                    "The auto-create budget of project {project_id} could not be read; not creating a database for collector endpoint {endpoint}."
                );
                false
            }
        }
    }

    /// Marks a service as seen now, with what its resource says of it. Whether it is still there.
    async fn write_service_seen(
        &self,
        service_id: &str,
        facts: &[(&'static str, String)],
    ) -> Result<bool, sqlx::Error> {
        let mut query = QueryBuilder::<Postgres>::new(
            r#"UPDATE "Service" SET "lastSeenAt" = CURRENT_TIMESTAMP"#,
        );
        for (column, value) in facts {
            query
                .push(format!(r#", "{column}" = "#))
                .push_bind(clamp_fact(column, value));
        }
        query
            .push(r#" WHERE "_id" = "#)
            .push_bind(service_id)
            .push(r#"::uuid AND "deletedAt" IS NULL"#);
        let written = query.build().execute(&self.pool).await?;
        Ok(written.rows_affected() > 0)
    }

    pub(super) async fn ensure_label_ids(
        &self,
        project_id: &str,
        labels: &[String],
    ) -> Vec<String> {
        if labels.len() >= MAX_LABELS_OF_A_RESOURCE {
            tracing::warn!(
                project_id,
                "a resource has {MAX_LABELS_OF_A_RESOURCE} labels or more, and no more are kept"
            );
        }
        let mut ids = Vec::new();
        for name in labels.iter().take(MAX_LABELS_OF_A_RESOURCE) {
            let found: Option<String> = sqlx::query_scalar(FIND_LABEL_BY_NAME_SQL)
                .bind(project_id)
                .bind(name)
                .fetch_optional(&self.pool)
                .await
                .ok()
                .flatten();
            if let Some(id) = found {
                ids.push(id);
                continue;
            }
            let slug = Slug::get_slug(name, Some(SERVICE_SLUG_MAX_LENGTH));
            let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
            match sqlx::query_scalar::<_, String>(CREATE_LABEL_SQL)
                .bind(project_id)
                .bind(name)
                .bind(slug)
                .bind(color)
                .fetch_one(&self.pool)
                .await
            {
                Ok(id) => {
                    announce_insert("Label", Uuid::parse_str(&id).ok().as_slice()).await;
                    ids.push(id);
                }
                Err(_) => {
                    if let Ok(Some(id)) = sqlx::query_scalar::<_, String>(FIND_LABEL_BY_NAME_SQL)
                        .bind(project_id)
                        .bind(name)
                        .fetch_optional(&self.pool)
                        .await
                    {
                        ids.push(id);
                    }
                }
            }
        }
        ids
    }

    /// Gives the row `id` of `table` the `labels` its telemetry sends, beside those it has.
    /// `<table>Label` joins them, by its column `id_column`.
    async fn attach_labels(
        &self,
        project_id: &str,
        (table, id_column): (&'static str, &'static str),
        id: &str,
        labels: &[String],
    ) {
        if labels.is_empty() {
            return;
        }
        let label_ids = self.ensure_label_ids(project_id, labels).await;
        if let Err(error) = self
            .attach_label_ids((table, id_column), id, &label_ids)
            .await
        {
            tracing::warn!(
                "{table} {id} did not get the labels of its telemetry, a later batch tries again: {error}"
            );
        }
    }

    /// Attaches the labels the row does not have, and records them as attached on their own, in one
    /// transaction. A database that nobody looked after is archived once it is silent, and a label
    /// counts as a person's unless it is recorded so; one the row has already may be a person's.
    async fn attach_label_ids(
        &self,
        (table, id_column): (&'static str, &'static str),
        id: &str,
        label_ids: &[String],
    ) -> Result<(), sqlx::Error> {
        let id = Uuid::parse_str(id).map_err(|error| sqlx::Error::Decode(error.into()))?;
        let attach = format!(
            r#"INSERT INTO "{table}Label" ("{id_column}", "labelId")
               SELECT $1, "_id" FROM "Label" WHERE "_id" = ANY($2::uuid[]) ORDER BY "_id"
               ON CONFLICT DO NOTHING
               RETURNING "labelId"::text"#
        );
        let mut transaction = self.pool.begin().await?;
        let attached: Vec<String> = sqlx::query_scalar(sqlx::AssertSqlSafe(attach))
            .bind(id)
            .bind(label_ids)
            .fetch_all(&mut *transaction)
            .await?;
        record_automatic_assignments_in(&mut *transaction, table, id, "labelIds", &attached)
            .await?;
        transaction.commit().await
    }
}

pub(super) type ServiceRow = (String, Option<i32>, Option<Value>);

/// The resolution of a database's row: its id and the retention of its telemetry.
pub(super) fn resolution_of_database(row: &DatabaseServerRow) -> ServiceResolution {
    ServiceResolution {
        service_id: row.id.to_string(),
        retain_telemetry_data_for_days: row.retain_telemetry_data_for_days.map(i64::from),
        telemetry_retention_config: row.telemetry_retention_config.clone(),
    }
}

/// `claimObservedDatabaseEndpoint`: the address a linked database's telemetry reports becomes
/// an alias of its row, so the traces of the applications that call that address join it
/// too - only a stable one (no name only its own network resolves, no pod's address) that
/// means one database everywhere, and only while nobody owns it: another database's is never
/// taken. Whether the claim settled: false only when it failed.
pub(super) async fn claim_observed_endpoint(
    writes: &DatabaseServerWrites<'_>,
    project: Uuid,
    row: &DatabaseServerRow,
    report: &DatabaseReport,
) -> bool {
    let Some(endpoint) = report.endpoint() else {
        return true;
    };
    if !report.resolved.is_endpoint_stable || endpoint.scope() != Scope::Global {
        return true;
    }
    let formatted = endpoint.format();
    match writes
        .claim_endpoint(project, row.id, &formatted, false, Utc::now())
        .await
    {
        Ok(Claim::OwnedByOther) => {
            tracing::debug!(
                "Database {} reports endpoint {formatted}, which another database already owns; not claimed.",
                row.id
            );
            true
        }
        Ok(_) => true,
        Err(err) => {
            tracing::warn!(
                "Claiming endpoint {formatted} for database {} failed: {err}",
                row.id
            );
            false
        }
    }
}

pub(super) fn resolution_of((service_id, retain, config): ServiceRow) -> ServiceResolution {
    ServiceResolution {
        service_id,
        retain_telemetry_data_for_days: retain.map(i64::from),
        telemetry_retention_config: config,
    }
}

pub(super) fn store_error(err: sqlx::Error) -> ServiceResolutionError {
    ServiceResolutionError::Store(err.to_string())
}

/// Why the service `service_name` was not read or written. PostgreSQL refuses a value it cannot
/// hold (SQLSTATE class 22) and a row that breaks a rule of its table (23) the next time too.
fn service_error(service_name: &str, err: sqlx::Error) -> ServiceResolutionError {
    let is_refused = err
        .as_database_error()
        .and_then(|err| err.code())
        .is_some_and(|code| code.starts_with("22") || code.starts_with("23"));
    if is_refused {
        ServiceResolutionError::NotFound(format!("{service_name}: {err}"))
    } else {
        store_error(err)
    }
}

/// The names a new service is tried under, until one is free: its `service.name`, then that with
/// a number behind it.
fn names_of_a_new_service(service_name: &str) -> impl Iterator<Item = String> + '_ {
    let numbered = (2..=MAX_SERVICES_CALLED_ALIKE).map(move |number| {
        let number = format!(" ({number})");
        let name = truncate_utf16(service_name, SERVICE_NAME_MAX_LENGTH - number.len());
        format!("{name}{number}")
    });
    std::iter::once(service_name.to_string()).chain(numbered)
}

#[async_trait]
impl TelemetryServiceStore for PgTelemetryServiceStore {
    async fn record_serverless_instance(
        &self,
        project_id: &str,
        serverless_function_id: &str,
        instance_name: &str,
    ) -> Result<(), ServiceResolutionError> {
        // A row seen again within the resighting window is not written again.
        sqlx::query(
            r#"INSERT INTO "ServerlessFunctionInstance" AS i
                 ("projectId", "serverlessFunctionId", "instanceName", "lastSeenAt",
                  "version", "createdByActorType")
               VALUES ($1::uuid, $2::uuid, $3, now(), 1, 'System')
               ON CONFLICT ("projectId", "serverlessFunctionId", "instanceName")
               DO UPDATE SET "lastSeenAt" = EXCLUDED."lastSeenAt",
                 "updatedAt" = now(),
                 "version" = i."version" + 1
               WHERE i."lastSeenAt" < EXCLUDED."lastSeenAt" - make_interval(mins => $4::int)"#,
        )
        .bind(project_id)
        .bind(serverless_function_id)
        .bind(crate::inventory::short_text(instance_name))
        .bind(SERVERLESS_INSTANCE_RESIGHTING_WINDOW_MINUTES)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_error)
    }

    async fn record_rum_client(
        &self,
        project_id: &str,
        rum_application_id: &str,
        client_name: &str,
        kind: RumClientKind,
    ) -> Result<(), ServiceResolutionError> {
        // An application deleted while its id was remembered gets no client.
        sqlx::query(
            r#"INSERT INTO "RumApplicationClient" AS c
                 ("projectId", "rumApplicationId", "clientName", "clientType", "lastSeenAt",
                  "version", "createdByActorType")
               SELECT a."projectId", a."_id", $3, $4, now(), 1, 'System'
               FROM "RumApplication" a
               WHERE a."projectId" = $1::uuid AND a."_id" = $2::uuid AND a."deletedAt" IS NULL
               ON CONFLICT ("projectId", "rumApplicationId", "clientName")
               DO UPDATE SET "clientType" = EXCLUDED."clientType",
                 "lastSeenAt" = EXCLUDED."lastSeenAt",
                 "updatedAt" = now(),
                 "version" = c."version" + 1
               WHERE c."lastSeenAt" < EXCLUDED."lastSeenAt" - make_interval(mins => $5::int)"#,
        )
        .bind(project_id)
        .bind(rum_application_id)
        .bind(crate::inventory::short_text(client_name))
        .bind(kind.as_str())
        .bind(RUM_CLIENT_RESIGHTING_WINDOW_MINUTES)
        .execute(&self.pool)
        .await
        .map(|_| ())
        .map_err(store_error)
    }

    async fn find_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        // `QueryHelper.findWithSameText`: case and the white space round it aside.
        let service_name = service_name_as_kept(service_name);
        for sql in [FIND_BY_TELEMETRY_NAME_SQL, FIND_BY_NAME_SQL] {
            let row: Option<ServiceRow> = sqlx::query_as(sqlx::AssertSqlSafe(sql))
                .bind(project_id)
                .bind(&service_name)
                .fetch_optional(&self.pool)
                .await
                .map_err(|err| service_error(&service_name, err))?;
            if let Some(row) = row {
                return Ok(Some(resolution_of(row)));
            }
        }
        Ok(None)
    }

    async fn create_service(
        &self,
        project_id: &str,
        service_name: &str,
    ) -> Result<ServiceResolution, ServiceResolutionError> {
        let service_name = service_name_as_kept(service_name);
        if service_name.is_empty() {
            let reason = "a service needs a name".to_string();
            return Err(ServiceResolutionError::NotFound(reason));
        }
        let color = SERVICE_COLORS[rand::thread_rng().gen_range(0..SERVICE_COLORS.len())];
        for name in names_of_a_new_service(&service_name) {
            let insert = sqlx::query_as::<Postgres, ServiceRow>(CREATE_SQL)
                .bind(project_id)
                .bind(&name)
                .bind(Slug::get_slug(&name, Some(SERVICE_SLUG_MAX_LENGTH)))
                .bind(&service_name)
                .bind(color);
            let created = self
                .insert(project_id, "Service", insert)
                .await
                .map_err(|err| service_error(&service_name, err))?;
            if let Some(row) = created {
                self.after_creating(project_id, "Service", &row.0).await;
                announce_insert("Service", Uuid::parse_str(&row.0).ok().as_slice()).await;
                return Ok(resolution_of(row));
            }
            // Another process created the service a moment before, or another service is called so.
            if let Some(found) = self.find_service(project_id, &service_name).await? {
                return Ok(found);
            }
        }
        Err(ServiceResolutionError::NotFound(format!(
            "{service_name}: {MAX_SERVICES_CALLED_ALIKE} services of the project are called so"
        )))
    }

    async fn find_or_create_resource(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
    ) -> Result<Option<ServiceResolution>, ServiceResolutionError> {
        let kind = resource.kind;
        // A database is found by what its own telemetry reports of it
        // (`find_or_create_database`), never made of an identifier alone.
        if kind == NonServiceResourceKind::DatabaseServer {
            return Ok(None);
        }
        let as_sent = js_trim(&resource.identifier);
        let identifier = if kind.is_a_machine() {
            same_text(as_sent)
        } else {
            as_sent.to_string()
        };
        let identifier = truncate_utf16(&identifier, SERVICE_NAME_MAX_LENGTH);
        if identifier.is_empty() {
            return Ok(None);
        }
        if let Some(row) = self
            .find_resource(project_id, kind, &identifier, as_sent)
            .await?
        {
            return Ok(Some(resolution_of(row)));
        }
        match self
            .create_resource(project_id, resource, &identifier)
            .await
        {
            Ok(row) => {
                self.after_creating(project_id, kind.table().table, &row.0)
                    .await;
                Ok(Some(resolution_of(row)))
            }
            // Another replica created it first.
            Err(_) => Ok(self
                .find_resource(project_id, kind, &identifier, as_sent)
                .await?
                .map(resolution_of)),
        }
    }

    async fn find_or_create_database(
        &self,
        project_id: &str,
        report: &DatabaseReport,
    ) -> Result<Option<DatabaseFound>, ServiceResolutionError> {
        let Ok(project) = Uuid::parse_str(project_id) else {
            return Ok(None);
        };
        let dashboard = self.dashboard_url();
        let writes = DatabaseServerWrites {
            pool: &self.pool,
            service: &self.pg_service,
            dashboard: &dashboard,
        };
        // The row the agent was told the id of; when it is not in the project, the row of the
        // address it reports.
        if let Some(linked) = report.resolved.linked_server_id.as_deref() {
            if let Some(found) = self
                .find_linked_database(&writes, project, report, linked)
                .await?
            {
                return Ok(Some(found));
            }
        }
        self.find_or_create_database_by_endpoint(&writes, project, report, Heartbeat::Resource)
            .await
    }

    async fn touch_service_maintenance(
        &self,
        project_id: &str,
        service_id: &str,
        facts: &[(&'static str, String)],
        labels: &[String],
    ) -> bool {
        let mut seen = self.write_service_seen(service_id, facts).await;
        if let (Err(err), false) = (&seen, facts.is_empty()) {
            // A value Postgres refuses never keeps the service from being seen.
            tracing::warn!(
                service_id,
                error = %err,
                "a service's version, environment, runtime and cloud were not written"
            );
            seen = self.write_service_seen(service_id, &[]).await;
        }
        match seen {
            // Deleted while its id was remembered: the caller finds it again.
            Ok(false) => return false,
            Ok(true) => {}
            Err(err) => {
                tracing::warn!(service_id, error = %err, "a service was not marked as seen");
            }
        }
        self.attach_labels(project_id, ("Service", "serviceId"), service_id, labels)
            .await;
        true
    }

    async fn touch_resource_maintenance(
        &self,
        project_id: &str,
        resource: &DiscoveredResource,
        resource_id: &str,
        labels: &[String],
        signal: TelemetryPillar,
    ) -> bool {
        let table = resource.kind.table().table;
        let mut set: Vec<&str> = match resource.heartbeat {
            Heartbeat::None => return true,
            Heartbeat::Agent => vec![r#""agentLastSeenAt" = CURRENT_TIMESTAMP"#],
            Heartbeat::Resource => vec![
                r#""lastSeenAt" = CURRENT_TIMESTAMP"#,
                r#""otelCollectorStatus" = 'connected'"#,
            ],
        };
        match (resource.kind, signal) {
            (NonServiceResourceKind::DatabaseServer, _) => {
                set.push(r#""collectorLastSeenAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Logs) => {
                set.push(r#""logsLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Traces) => {
                set.push(r#""tracesLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            (NonServiceResourceKind::RumApplication, TelemetryPillar::Metrics) => {
                set.push(r#""metricsLastReceivedAt" = CURRENT_TIMESTAMP"#);
            }
            _ => {}
        }
        let mut query =
            QueryBuilder::<Postgres>::new(format!(r#"UPDATE "{table}" SET {}"#, set.join(", ")));
        for (column, value) in &resource.facts {
            query
                .push(format!(r#", "{column}" = "#))
                .push_bind(clamp_fact(column, value));
        }
        query
            .push(r#" WHERE "_id" = "#)
            .push_bind(resource_id)
            .push(r#"::uuid AND "deletedAt" IS NULL"#);
        match query.build().execute(&self.pool).await {
            // Deleted while its id was remembered: the caller finds it again.
            Ok(done) if done.rows_affected() == 0 => return false,
            Ok(_) => {}
            Err(err) => tracing::warn!("{table} {resource_id} was not marked as seen: {err}"),
        }
        if let Some(report) = resource.database.as_deref() {
            self.reconcile_database(project_id, resource_id, &report.resolved.system)
                .await;
        }
        self.attach_resource_labels(project_id, resource.kind, resource_id, labels)
            .await;
        true
    }

    async fn link_host_to_proxmox_guest(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
    ) -> Result<bool, ServiceResolutionError> {
        let linked: Option<Option<String>> = sqlx::query_scalar(
            r#"SELECT "proxmoxClusterId"::text FROM "Host"
               WHERE "_id" = $1::uuid AND "deletedAt" IS NULL"#,
        )
        .bind(host_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some(linked) = linked else {
            return Ok(false);
        };
        if linked.is_some() {
            return Ok(true);
        }
        // `ProxmoxResourceService.findGuestClusterIdByName`: `findWithSameText`, the name
        // trimmed and compared whatever its case, and of two guests so called the newest, as
        // `findOneBy` reads with no order asked.
        let name = host_name.trim();
        if name.is_empty() {
            return Ok(false);
        }
        let cluster: Option<String> = sqlx::query_scalar(
            r#"SELECT "proxmoxClusterId"::text FROM "ProxmoxResource"
               WHERE "projectId" = $1::uuid AND "kind" = 'Guest' AND LOWER("name") = LOWER($2)
                 AND "deletedAt" IS NULL
               ORDER BY "createdAt" DESC
               LIMIT 1"#,
        )
        .bind(project_id)
        .bind(name)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some(cluster) = cluster else {
            return Ok(false);
        };
        // A link made meanwhile, by a person or another replica, stands.
        sqlx::query(
            r#"UPDATE "Host" SET "proxmoxClusterId" = $1::uuid, "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2::uuid AND "proxmoxClusterId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(&cluster)
        .bind(host_id)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(true)
    }

    async fn link_host_to_openstack(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
        host_id_attribute: Option<&str>,
    ) -> Result<bool, ServiceResolutionError> {
        let (Ok(project), Ok(host)) = (
            uuid::Uuid::parse_str(project_id),
            uuid::Uuid::parse_str(host_id),
        ) else {
            return Ok(false);
        };
        let found: Option<(Option<uuid::Uuid>, Option<String>)> = sqlx::query_as(
            r#"SELECT "openStackCloudId", "hostId" FROM "Host"
               WHERE "_id" = $1 AND "deletedAt" IS NULL"#,
        )
        .bind(host)
        .fetch_optional(&self.pool)
        .await
        .map_err(store_error)?;
        let Some((linked, said_before)) = found else {
            return Ok(false);
        };
        if linked.is_some() {
            return Ok(true);
        }
        // A batch that does not carry `host.id` still comes from the host that once said it:
        // without it, a guest called what a hypervisor is called would read as that machine.
        let host_id_attribute = host_id_attribute
            .filter(|said| !said.is_empty())
            .or(said_before.as_deref());
        let Some(cloud) = openstack_links::find_cloud_of_host(
            &self.pool,
            project,
            host_id_attribute,
            Some(host_name),
        )
        .await
        .map_err(store_error)?
        else {
            return Ok(false);
        };
        // A link made meanwhile, by a person or another replica, stands.
        sqlx::query(
            r#"UPDATE "Host" SET "openStackCloudId" = $1, "updatedAt" = CURRENT_TIMESTAMP
               WHERE "_id" = $2 AND "openStackCloudId" IS NULL AND "deletedAt" IS NULL"#,
        )
        .bind(cloud)
        .bind(host)
        .execute(&self.pool)
        .await
        .map_err(store_error)?;
        Ok(true)
    }

    async fn place_host_in_topology(
        &self,
        project_id: &str,
        host_id: &str,
        host_name: &str,
    ) -> Result<(), ServiceResolutionError> {
        let (Ok(project), Ok(host)) = (
            uuid::Uuid::parse_str(project_id),
            uuid::Uuid::parse_str(host_id),
        ) else {
            return Ok(());
        };
        let Some(placement) = openstack_links::placement_of_host(&self.pool, project, host)
            .await
            .map_err(store_error)?
        else {
            return Ok(());
        };
        let host_key = entity_key(
            project_id,
            EntityType::Host,
            &BTreeMap::from([("host.name".to_string(), host_name.to_string())]),
        );
        let mut services = openstack_links::services_on_host(&self.pool, project, &host_key)
            .await
            .map_err(store_error)?;
        // With no service on it, the cloud's parts are still drawn.
        if services.is_empty() {
            services.push((None, None));
        }
        for (name, namespace) in &services {
            let service = name.as_deref().map(|name| (name, namespace.as_deref()));
            let Some(attributes) = openstack_links::placement_attributes(&placement, service)
            else {
                continue;
            };
            let sent: Vec<KeyValue> = attributes
                .iter()
                .map(|(key, value)| KeyValue {
                    key: key.clone(),
                    value: AnyValue::String(value.clone()),
                })
                .collect();
            let entities =
                extract_registry_entities(project_id, &attributes, &sent, "", "", &BTreeMap::new());
            reconcile_entities_in_pg(&self.pool, project_id, &entities, &sent, chrono::Utc::now())
                .await;
        }
        Ok(())
    }

    async fn attach_resource_labels(
        &self,
        project_id: &str,
        kind: NonServiceResourceKind,
        resource_id: &str,
        labels: &[String],
    ) {
        let table = kind.table();
        let labelled = (table.table, table.label_column);
        self.attach_labels(project_id, labelled, resource_id, labels)
            .await;
    }

    async fn index_metrics(&self, project_id: &str, metrics: &[MetricTypeEntry]) {
        if metrics.is_empty() {
            return;
        }
        index_metric_name_service_name_map(
            &self.pool,
            &self.pg_service,
            self.valkey.as_deref(),
            project_id,
            metrics,
        )
        .await;
    }

    fn pg_pool(&self) -> Option<&PgPool> {
        Some(&self.pool)
    }
}
