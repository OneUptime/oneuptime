//! What the import, naming and auto import routes do and answer
//! (`NetworkDeviceDiscoveryImportAPI`, `NetworkDeviceNamingAPI`, `NetworkRuleRun`), for a server
//! whose records are in PostgreSQL. Who may call each is asked here as Node asked it, beside
//! what the routes ask of every caller, and whether they may read what it is about: the scan an
//! import was made of, or the devices it brings in.

use super::auto_import::{AutoImporter, RunRefusal, AUTO_IMPORT_LOCK};
use super::model::{ImportRow, ImportSource};
use super::runner::ImportError;
use super::start::Asker;
use super::store::{self, ListedImports};
use crate::network_alert_policy_engine::MonitorPlanCheck;
use crate::network_inventory::{
    assert_can_read_devices, assert_can_read_discovered_devices, assert_can_see_imports,
};
use crate::network_naming::{
    apply_renames, load_context, plan_existing, preview, Rename, MAX_DEVICES_PER_PLAN,
    MAX_RENAMES_PER_APPLY,
};
use crate::shown_image_access::{build_pg_service, enrich_props_for_project};
use crate::state::CoreDomainState;
use crate::DomainError;
use axum::Json;
use ou_db_pg::table_permission::{
    assert_may_change_every_record, check_model_permissions, ModelPermissions,
};
use ou_db_pg::{find_table, DatabaseRequestType, InteractionProps, PgService};
use ou_jobs::lock::SharedLock;
use ou_schema_ir::PgTableDescriptor;
use serde_json::{json, Map, Value};
use sqlx::PgPool;
use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;
use uuid::Uuid;

/// Imports a list shows (`ACTIVE_LIST_LIMIT`).
const ACTIVE_LIST_LIMIT: i64 = 20;
/// How long a person's run of a rule waits for a sweep that is on.
const SWEEP_WAIT: Duration = Duration::from_secs(10);
/// What an import that is not there answers.
const IMPORT_NOT_FOUND: &str = "This import was not found.";

type Answer = Result<Json<Value>, DomainError>;

impl From<ImportError> for DomainError {
    fn from(err: ImportError) -> Self {
        match err {
            ImportError::NotAuthorized(message) => Self::NotAuthorized(message),
            ImportError::BadData(message) => Self::BadData(message),
            ImportError::Server(message) => Self::Internal(message),
        }
    }
}

/// Where what an import is made of is kept.
fn table_of(source: ImportSource) -> Result<&'static PgTableDescriptor, DomainError> {
    let name = match source {
        ImportSource::Scan => "NetworkDeviceDiscoveryScan",
        ImportSource::Devices => "NetworkDevice",
        ImportSource::DiscoveredDevices => "NetworkEndpoint",
    };
    find_table(name).ok_or_else(|| DomainError::Internal(format!("No table {name} is known.")))
}

fn server(err: sqlx::Error) -> DomainError {
    DomainError::Internal(err.to_string())
}

fn bad(message: impl Into<String>) -> DomainError {
    DomainError::BadData(message.into())
}

/// The permissions of a table's records.
fn permissions_of(table_name: &str) -> Result<ModelPermissions, DomainError> {
    find_table(table_name)
        .map(ModelPermissions::for_table)
        .ok_or_else(|| DomainError::Internal(format!("No table {table_name} is known.")))
}

/// Refuses a caller who may not see an import made of `source` (`assertCanSeeImport`).
fn assert_can_see_source(
    props: &InteractionProps,
    source: ImportSource,
) -> Result<(), DomainError> {
    match source {
        ImportSource::Scan => assert_can_see_imports(props),
        ImportSource::Devices => assert_can_read_devices(props),
        ImportSource::DiscoveredDevices => assert_can_read_discovered_devices(props),
    }
}

/// `readPlanDeviceIds`: the devices a plan is asked of; `None` for every one.
fn read_plan_device_ids(value: Option<&Value>) -> Result<Option<Vec<Uuid>>, DomainError> {
    const REFUSAL: &str = "Pick the devices to check from the list.";
    let ids = match value {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Array(ids)) => ids,
        Some(_) => return Err(bad(REFUSAL)),
    };
    if ids.len() > MAX_DEVICES_PER_PLAN {
        return Err(bad(format!(
            "Check at most {MAX_DEVICES_PER_PLAN} devices at once."
        )));
    }
    ids.iter()
        .map(|id| {
            id.as_str()
                .and_then(|id| Uuid::parse_str(id.trim()).ok())
                .ok_or_else(|| bad(REFUSAL))
        })
        .collect::<Result<Vec<Uuid>, DomainError>>()
        .map(Some)
}

/// `readRenames`.
fn read_renames(value: Option<&Value>) -> Result<Vec<Rename>, DomainError> {
    let items = value
        .and_then(Value::as_array)
        .filter(|items| !items.is_empty())
        .ok_or_else(|| bad("Pick at least one device to rename."))?;
    if items.len() > MAX_RENAMES_PER_APPLY {
        return Err(bad(format!(
            "Rename at most {MAX_RENAMES_PER_APPLY} devices at once."
        )));
    }
    let mut renames: Vec<Rename> = Vec::with_capacity(items.len());
    let mut seen: HashSet<String> = HashSet::new();
    for item in items {
        let text = |key: &str| item.get(key).and_then(Value::as_str);
        let device_id = text("deviceId").unwrap_or_default().trim().to_string();
        let names = (text("fromName"), text("toName"));
        let (Ok(_), (Some(from), Some(to))) = (Uuid::parse_str(&device_id), names) else {
            return Err(bad(
                "Each rename needs the device, the name it has and the name it gets.",
            ));
        };
        if to.trim().is_empty() {
            return Err(bad(
                "Each rename needs the device, the name it has and the name it gets.",
            ));
        }
        if seen.insert(device_id.clone()) {
            renames.push(Rename {
                device_id,
                from: from.to_string(),
                to: to.to_string(),
            });
        }
    }
    Ok(renames)
}

/// Refuses a person who may not run a network rule over every device
/// (`NetworkRuleRun.assertCanRunRule`): they may change every rule of its kind, and make, or
/// change, every network device.
pub(crate) fn assert_can_run_rule(
    props: &InteractionProps,
    rule_table: &str,
    rules: &str,
    makes_devices: bool,
) -> Result<(), DomainError> {
    assert_may_change_every_record(
        &permissions_of(rule_table)?,
        props,
        DatabaseRequestType::Update,
        &format!("You do not have permission to run {rules}."),
        None,
    )?;
    let (write, message, missing) = if makes_devices {
        (
            DatabaseRequestType::Create,
            format!("You do not have permission to create network devices anywhere in this project, which running {rules} does."),
            "Create Network Device",
        )
    } else {
        (
            DatabaseRequestType::Update,
            format!("You do not have permission to edit every network device in this project, which running {rules} does."),
            "Edit Network Device",
        )
    };
    Ok(assert_may_change_every_record(
        &permissions_of("NetworkDevice")?,
        props,
        write,
        &message,
        Some(missing),
    )?)
}

/// What these routes read and write through, for who called.
pub(crate) struct NetworkWork {
    service: Arc<PgService>,
    pool: PgPool,
    plans: MonitorPlanCheck,
    project_id: Uuid,
    props: InteractionProps,
}

impl NetworkWork {
    /// For a caller of `project_id`; `None` on a server with no PostgreSQL.
    pub(crate) async fn of(
        state: &CoreDomainState,
        project_id: &str,
        props: &InteractionProps,
    ) -> Result<Option<Self>, DomainError> {
        let Some(pool) = state.store.pg_pool() else {
            return Ok(None);
        };
        let config = &state.config;
        let service = state.records.clone().unwrap_or_else(|| {
            Arc::new(build_pg_service(
                pool,
                &config.encryption_secret,
                config.previous_encryption_secret.as_deref(),
                config.billing_enabled,
            ))
        });
        Ok(Some(Self {
            service,
            pool: pool.clone(),
            plans: MonitorPlanCheck::new(
                config.billing_enabled,
                state.subscription_plans.clone(),
                usize::try_from(config.free_plan_active_monitor_limit).unwrap_or(usize::MAX),
            ),
            project_id: Uuid::parse_str(project_id).map_err(|_| bad("Invalid project ID."))?,
            props: enrich_props_for_project(pool, props, project_id).await?,
        }))
    }

    fn asker(&self) -> Asker<'_> {
        Asker {
            service: &self.service,
            pool: &self.pool,
            plans: &self.plans,
            project_id: self.project_id,
            props: &self.props,
        }
    }

    fn user_id(&self) -> Option<Uuid> {
        let id = self.props.user_id.as_deref()?;
        Uuid::parse_str(id.trim()).ok()
    }

    fn view(&self, import: &ImportRow, all_results: bool) -> Value {
        import.view(self.user_id(), all_results)
    }

    /// Whether the caller reads every record of the project that an import of `source` may be
    /// made of. Refused when they may read none.
    fn reads_every(&self, source: ImportSource) -> Result<bool, DomainError> {
        assert_can_see_source(&self.props, source)?;
        Ok(self
            .service
            .reads_every_record(table_of(source)?, &self.props)?)
    }

    /// Those of `scans` that the caller reads.
    async fn scans_read(&self, scans: &[Uuid]) -> Result<Vec<Uuid>, DomainError> {
        let table = table_of(ImportSource::Scan)?;
        Ok(self
            .service
            .ids_read_among(table, scans, &self.props)
            .await?)
    }

    /// Whether the caller sees `import`: one of a scan, whoever reads the scan; any other, who
    /// started it and whoever reads every record it may be made of.
    async fn sees(&self, import: &ImportRow) -> Result<bool, DomainError> {
        if self.reads_every(import.source())? {
            return Ok(true);
        }
        Ok(match import.scan_id {
            Some(scan) => !self.scans_read(&[scan]).await?.is_empty(),
            None => self.user_id().is_some() && import.created_by_user_id == self.user_id(),
        })
    }

    /// The import `id`, when it is the project's and the caller may see it
    /// (`findImportAsPerson`).
    async fn find(&self, id: Uuid, with_hosts: bool) -> Result<ImportRow, DomainError> {
        let import = store::read_import(&self.pool, id, with_hosts)
            .await
            .map_err(server)?
            .filter(|import| import.project_id == self.project_id)
            .ok_or_else(|| bad(IMPORT_NOT_FOUND))?;
        if self.sees(&import).await? {
            Ok(import)
        } else {
            Err(bad(IMPORT_NOT_FOUND))
        }
    }

    /// Answers with an import as it is now.
    pub(crate) async fn show_import(&self, id: Uuid, all_results: bool) -> Answer {
        let import = self.find(id, false).await?;
        Ok(Json(json!({ "import": self.view(&import, all_results) })))
    }

    /// Queues an import of what `body` picks.
    pub(crate) async fn start_import(
        &self,
        source: ImportSource,
        body: &Map<String, Value>,
    ) -> Answer {
        let asker = self.asker();
        let id = match source {
            ImportSource::Scan => asker.import_scan(body).await,
            ImportSource::DiscoveredDevices => asker.import_endpoints(body).await,
            ImportSource::Devices => asker.monitor_devices(body).await,
        }?;
        self.show_import(id, false).await
    }

    /// The last import of a scan, if any that the caller may see.
    pub(crate) async fn latest_import(&self, scan_id: Uuid) -> Answer {
        let latest = if self.scans_read(&[scan_id]).await?.is_empty() {
            None
        } else {
            store::latest_of_scan(&self.pool, self.project_id, scan_id)
                .await
                .map_err(server)?
        };
        Ok(Json(json!({
            "import": latest.map(|import| self.view(&import, false)),
        })))
    }

    /// The imports under way that the caller may see.
    pub(crate) async fn active_imports(&self) -> Answer {
        let may_see = |source: ImportSource| assert_can_see_source(&self.props, source).is_ok();
        let of_others = [ImportSource::DiscoveredDevices, ImportSource::Devices];
        let sees_scans = may_see(ImportSource::Scan);
        if !sees_scans && !of_others.into_iter().any(may_see) {
            assert_can_see_imports(&self.props)?;
        }
        let mut listed = ListedImports {
            of_scans: Some(Vec::new()),
            of_others: false,
            started_by: self.user_id(),
        };
        if sees_scans {
            listed.of_scans = if self.reads_every(ImportSource::Scan)? {
                None
            } else {
                let scans = store::scans_being_imported(&self.pool, self.project_id)
                    .await
                    .map_err(server)?;
                Some(self.scans_read(&scans).await?)
            };
        }
        for source in of_others {
            listed.of_others |= may_see(source) && self.reads_every(source)?;
        }
        let active = store::active_imports(&self.pool, self.project_id, &listed, ACTIVE_LIST_LIMIT)
            .await
            .map_err(server)?;
        let mut views = Vec::new();
        for import in &active {
            let source = import.source();
            // The statement has left the scans' out that they do not read.
            if may_see(source) && (source == ImportSource::Scan || self.sees(import).await?) {
                views.push(self.view(import, false));
            }
        }
        Ok(Json(json!({ "imports": views })))
    }

    /// Stops an import.
    pub(crate) async fn stop_import(&self, id: Uuid) -> Answer {
        let import = self.find(id, false).await?;
        self.asker().stop(&import).await?;
        self.show_import(id, false).await
    }

    /// Tries an import's failed hosts again.
    pub(crate) async fn retry_import(&self, id: Uuid) -> Answer {
        let earlier = self.find(id, true).await?;
        let id = self.asker().retry(&earlier).await?;
        self.show_import(id, false).await
    }

    /// The preview, without which rules name the devices for a caller who may not read them
    /// (`previewForPerson`).
    fn preview_for_caller(&self, mut preview: Value) -> Answer {
        let may_read_rules = check_model_permissions(
            &permissions_of("NetworkDeviceNamingRule")?,
            &self.props,
            DatabaseRequestType::Read,
        )
        .is_ok();
        if !may_read_rules {
            let items = preview.get_mut("items").and_then(Value::as_array_mut);
            for item in items.into_iter().flatten().filter_map(Value::as_object_mut) {
                item.remove("ruleId");
                item.remove("ruleName");
            }
        }
        Ok(Json(preview))
    }

    /// What the naming rules would name the devices made of a scan's hosts.
    pub(crate) async fn preview_scan_names(&self, body: &Map<String, Value>) -> Answer {
        let (hosts, short) = self.asker().read_scan_hosts(body).await?;
        let context = load_context(&self.pool, self.project_id)
            .await
            .map_err(server)?;
        self.preview_for_caller(preview(context, &hosts, short))
    }

    /// What they would name the devices made of discovered ones.
    pub(crate) async fn preview_endpoint_names(&self, body: &Map<String, Value>) -> Answer {
        let (hosts, _) = self.asker().read_endpoints(body.get("endpointIds")).await?;
        let context = load_context(&self.pool, self.project_id)
            .await
            .map_err(server)?;
        self.preview_for_caller(preview(context, &hosts, false))
    }

    /// What they would rename of the devices the project has.
    pub(crate) async fn plan_names(&self, body: &Map<String, Value>) -> Answer {
        let ids = read_plan_device_ids(body.get("deviceIds"))?;
        plan_existing(&self.pool, self.project_id, ids.as_deref())
            .await
            .map(Json)
            .map_err(server)
    }

    /// Renames the devices a person picked in a plan.
    pub(crate) async fn apply_names(&self, body: &Map<String, Value>) -> Answer {
        let renames = read_renames(body.get("renames"))?;
        Ok(Json(
            apply_renames(
                &self.service,
                &self.pool,
                self.project_id,
                &renames,
                &self.props,
            )
            .await?,
        ))
    }

    /// Runs an auto import rule over the scans the project has.
    pub(crate) async fn run_auto_import_rule(&self, rule_id: Uuid, is_dry_run: bool) -> Answer {
        assert_can_run_rule(
            &self.props,
            "NetworkDeviceAutoImportRule",
            "auto-import rules",
            true,
        )?;
        let template: Option<Uuid> = sqlx::query_scalar(
            r#"SELECT "monitorTemplateId" FROM "NetworkDeviceAutoImportRule"
               WHERE "_id" = $1 AND "projectId" = $2 AND "deletedAt" IS NULL"#,
        )
        .bind(rule_id)
        .bind(self.project_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(server)?
        .ok_or_else(|| bad("Auto-import rule not found."))?;
        if let Some(template_id) = template {
            assert_may_change_every_record(
                &permissions_of("Monitor")?,
                &self.props,
                DatabaseRequestType::Create,
                "You do not have permission to create monitors anywhere in this project, which running this auto-import rule does.",
                Some("Create Monitor"),
            )?;
            let table = find_table("MonitorTemplate").ok_or_else(|| {
                DomainError::Internal("No monitor templates are kept.".to_string())
            })?;
            let mut select = Map::new();
            select.insert("_id".to_string(), Value::Bool(true));
            let readable = self
                .service
                .find_one_by_id(table, template_id, Some(&select), &self.props)
                .await?;
            if readable.is_none() {
                return Err(DomainError::NotAuthorized(
                    "You do not have permission to read the Monitor Template selected by this auto-import rule."
                        .to_string(),
                ));
            }
        }
        let importer = AutoImporter {
            service: &self.service,
            pool: &self.pool,
            plans: &self.plans,
        };
        // One at a time with the sweep, which would make the same devices; a dry run makes none.
        let lock = if is_dry_run {
            None
        } else {
            let lock = SharedLock::wait_for(&self.pool, AUTO_IMPORT_LOCK, SWEEP_WAIT)
                .await
                .map_err(server)?
                .ok_or_else(|| {
                    bad("An automatic import sweep is currently running. Try again in a minute — hosts it imports are skipped by your run anyway.")
                })?;
            Some(lock)
        };
        let ran = importer
            .run_rule(self.project_id, rule_id, template, is_dry_run, &self.props)
            .await;
        if let Some(lock) = lock {
            lock.release().await;
        }
        match ran {
            Ok(mut result) => {
                // The addresses are of the scans, which not everybody who may import reads.
                let scans = permissions_of("NetworkDeviceDiscoveryScan")?;
                let read = DatabaseRequestType::Read;
                if check_model_permissions(&scans, &self.props, read).is_err() {
                    result.matched_ip_address_sample.clear();
                }
                Ok(Json(result.to_json()))
            }
            Err(RunRefusal::Refused(message)) => Err(bad(message)),
            Err(RunRefusal::Server(message)) => Err(DomainError::Internal(message)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_plan_and_its_renames_are_read_as_node_reads_them() {
        let id = Uuid::from_u128(1).to_string();
        assert!(matches!(read_plan_device_ids(None), Ok(None)));
        assert!(matches!(
            read_plan_device_ids(Some(&json!([format!(" {id} ")]))),
            Ok(Some(ids)) if ids == [Uuid::from_u128(1)]
        ));
        assert!(read_plan_device_ids(Some(&json!(["x"]))).is_err());
        assert!(read_plan_device_ids(Some(&json!("x"))).is_err());

        let rename = json!({ "deviceId": id, "fromName": "a", "toName": "b" });
        let read = read_renames(Some(&json!([rename, rename])));
        assert!(matches!(read, Ok(renames) if renames.len() == 1 && renames[0].to == "b"));
        for wrong in [
            json!([]),
            json!([{ "deviceId": id, "fromName": "a", "toName": " " }]),
            json!([{ "deviceId": "x", "fromName": "a", "toName": "b" }]),
            json!([{ "deviceId": id, "toName": "b" }]),
        ] {
            assert!(read_renames(Some(&wrong)).is_err(), "{wrong}");
        }
    }

    #[tokio::test]
    async fn network_import_routes_validators_permissions_and_work_pg_coverage_push(
    ) -> Result<(), Box<dyn std::error::Error>> {
        // 1. From<ImportError> for DomainError + permissions_of + over-limit arrays
        assert!(matches!(
            DomainError::from(ImportError::NotAuthorized("no".into())),
            DomainError::NotAuthorized(_)
        ));
        assert!(matches!(
            DomainError::from(ImportError::BadData("bad".into())),
            DomainError::BadData(_)
        ));
        assert!(matches!(
            DomainError::from(ImportError::Server("srv".into())),
            DomainError::Internal(_)
        ));
        assert!(permissions_of("NoSuchTableXYZ").is_err());

        let too_many_ids: Vec<Value> = (0..=MAX_DEVICES_PER_PLAN)
            .map(|_| json!(Uuid::new_v4().to_string()))
            .collect();
        assert!(read_plan_device_ids(Some(&Value::Array(too_many_ids))).is_err());
        let too_many_renames: Vec<Value> = (0..=MAX_RENAMES_PER_APPLY)
            .map(
                |_| json!({"deviceId": Uuid::new_v4().to_string(), "fromName": "a", "toName": "b"}),
            )
            .collect();
        assert!(read_renames(Some(&Value::Array(too_many_renames))).is_err());

        // 2. assert_can_run_rule: master admin passes, unauthorized fails for both makes_devices=true/false
        let mut root = InteractionProps::root();
        root.is_master_admin = true;
        root.user_id = Some(Uuid::new_v4().to_string());
        assert!(assert_can_run_rule(
            &root,
            "NetworkDeviceAutoImportRule",
            "auto-import rules",
            true
        )
        .is_ok());
        assert!(
            assert_can_run_rule(&root, "NetworkDeviceNamingRule", "naming rules", false).is_ok()
        );
        let unauth = InteractionProps::default();
        assert!(assert_can_run_rule(
            &unauth,
            "NetworkDeviceAutoImportRule",
            "auto-import rules",
            true
        )
        .is_err());
        assert!(
            assert_can_run_rule(&unauth, "NetworkDeviceNamingRule", "naming rules", false).is_err()
        );

        // 3. NetworkWork::of returns None when no PG pool
        let mem_state = CoreDomainState::with_in_memory_providers(
            crate::state::CoreDomainConfig::default(),
            Arc::new(ou_base_api::InMemoryAuthResolver::new("secret")),
            Arc::new(crate::state::InMemoryCoreStore::new()),
        );
        assert!(
            NetworkWork::of(&mem_state, &Uuid::new_v4().to_string(), &root)
                .await?
                .is_none()
        );

        // 4. Real PG NetworkWork operations
        let Some((_db, pool)) = ou_db_pg::testing::fresh_pool().await? else {
            return Ok(());
        };
        let pid = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Project" ("_id", "name", "slug", "createdAt", "updatedAt", "version")
               VALUES ($1, 'NetImp', $2, NOW(), NOW(), 1)"#,
        )
        .bind(pid)
        .bind(format!("ni-{}", pid.simple()))
        .execute(&pool)
        .await?;

        let service = Arc::new(build_pg_service(&pool, "", None, false));
        let mut work_props = root.clone();
        work_props.tenant_id = Some(pid.to_string());
        work_props.user_tenant_access_permission.insert(
            pid.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![ou_db_pg::UserPermission::allow("ProjectOwner")],
                is_sso_sign_in_awaited: false,
            },
        );
        let work = NetworkWork {
            service,
            pool: pool.clone(),
            plans: MonitorPlanCheck::new(
                false,
                ou_billing::SubscriptionPlans::default(),
                usize::MAX,
            ),
            project_id: pid,
            props: work_props,
        };

        // show_import / stop_import / retry_import missing -> BadData
        assert!(work.show_import(Uuid::new_v4(), false).await.is_err());
        assert!(work.stop_import(Uuid::new_v4()).await.is_err());
        assert!(work.retry_import(Uuid::new_v4()).await.is_err());
        // latest_import / active_imports / plan_names
        let latest = work.latest_import(Uuid::new_v4()).await?;
        assert!(latest.0["import"].is_null());
        let active = work.active_imports().await?;
        assert_eq!(active.0["imports"], json!([]));
        let plan = work.plan_names(&Map::new()).await?;
        assert!(plan.0.is_object());
        // run_auto_import_rule missing rule -> BadData; with rule + template -> covers lines 403-448!
        assert!(work
            .run_auto_import_rule(Uuid::new_v4(), true)
            .await
            .is_err());
        let tpl_id = Uuid::new_v4();
        let rule_id = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "MonitorTemplate" (
                   "_id", "projectId", "templateName", "slug", "monitorType", "version"
               ) VALUES ($1, $2, 'RouteTpl', $3, 'Network Device', 1)"#,
        )
        .bind(tpl_id)
        .bind(pid)
        .bind(format!("rtpl-{}", tpl_id.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule" (
                   "_id", "projectId", "name", "isEnabled", "isExclusion",
                   "monitorTemplateId", "ipMatchTarget", "version"
               ) VALUES ($1, $2, 'RouteRule', TRUE, FALSE, $3, '10.99.0.0/24', 1)"#,
        )
        .bind(rule_id)
        .bind(pid)
        .bind(tpl_id)
        .execute(&pool)
        .await?;
        let dry_res = work.run_auto_import_rule(rule_id, true).await?;
        assert!(dry_res.0["isDryRun"].as_bool() == Some(true));
        let live_res = work.run_auto_import_rule(rule_id, false).await?;
        assert!(live_res.0["isDryRun"].as_bool() == Some(false));

        // Missing template row -> NotAuthorized on readable check
        let missing_tpl_rule = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceAutoImportRule" (
                   "_id", "projectId", "name", "isEnabled", "isExclusion",
                   "monitorTemplateId", "ipMatchTarget", "version"
               ) VALUES ($1, $2, 'NoTplRule', TRUE, FALSE, NULL, '10.99.0.0/24', 1)"#,
        )
        .bind(missing_tpl_rule)
        .bind(pid)
        .execute(&pool)
        .await?;
        // The addresses a run matched are told to whoever may read the scans they are from.
        let probe = Uuid::new_v4();
        sqlx::query(
            r#"INSERT INTO "Probe" ("_id", "projectId", "name", "slug", "key", "probeVersion", "version")
               VALUES ($1, $2, 'Branch', $3, $3, '1.0.0', 1)"#,
        )
        .bind(probe)
        .bind(pid)
        .bind(format!("branch-{}", probe.simple()))
        .execute(&pool)
        .await?;
        sqlx::query(
            r#"INSERT INTO "NetworkDeviceDiscoveryScan" (
                   "projectId", "probeId", "cidr", "status", "discoveredDevices", "version"
               ) VALUES ($1, $2, '10.99.0.0/24', 'Completed', $3, 1)"#,
        )
        .bind(pid)
        .bind(probe)
        .bind(json!([{ "ipAddress": "10.99.0.5", "sysName": "edge", "snmpReachable": true }]))
        .execute(&pool)
        .await?;
        let of_an_owner = work.run_auto_import_rule(missing_tpl_rule, true).await?;
        assert_eq!(
            of_an_owner.0["matchedIpAddressSample"],
            json!(["10.99.0.5"])
        );
        let mut blocked = InteractionProps {
            user_id: Some(Uuid::new_v4().to_string()),
            tenant_id: Some(pid.to_string()),
            ..InteractionProps::default()
        };
        blocked.user_tenant_access_permission.insert(
            pid.to_string(),
            ou_db_pg::UserTenantAccessPermission {
                permissions: vec![
                    ou_db_pg::UserPermission::allow("ProjectOwner"),
                    ou_db_pg::UserPermission::block("ReadNetworkDeviceDiscoveryScan"),
                ],
                is_sso_sign_in_awaited: false,
            },
        );
        let work = NetworkWork {
            props: blocked,
            ..work
        };
        let of_one_blocked = work.run_auto_import_rule(missing_tpl_rule, true).await?;
        assert_eq!(of_one_blocked.0["hostsMatched"], json!(1));
        assert_eq!(of_one_blocked.0["matchedIpAddressSample"], json!([]));

        // preview_for_caller strips ruleId/ruleName for caller without rule read permission
        let unauth_work = NetworkWork {
            props: unauth,
            ..work
        };
        assert!(unauth_work.active_imports().await.is_err());
        let stripped = unauth_work.preview_for_caller(json!({
            "items": [{"deviceId": "1", "ruleId": "r1", "ruleName": "Rule 1", "name": "sw1"}]
        }))?;
        assert!(stripped.0["items"][0].get("ruleId").is_none());
        assert!(stripped.0["items"][0].get("ruleName").is_none());

        // ... and for one whose team blocks the rules from them, whatever else they are allowed
        let member = ou_db_pg::UserPermission::allow("ProjectMember");
        let block = ou_db_pg::UserPermission::block("ReadNetworkDeviceNamingRule");
        let mut work = unauth_work;
        for (permissions, sees_rules) in
            [(vec![member.clone()], true), (vec![member, block], false)]
        {
            let held = ou_db_pg::UserTenantAccessPermission {
                permissions,
                is_sso_sign_in_awaited: false,
            };
            work.props = InteractionProps {
                user_id: Some(Uuid::new_v4().to_string()),
                tenant_id: Some(pid.to_string()),
                user_tenant_access_permission: [(pid.to_string(), held)].into(),
                ..InteractionProps::default()
            };
            let preview = work.preview_for_caller(json!({
                "items": [{"deviceId": "1", "ruleId": "r1", "ruleName": "Rule 1", "name": "sw1"}]
            }))?;
            for told in ["ruleId", "ruleName"] {
                let is_told = preview.0["items"][0].get(told).is_some();
                assert_eq!(is_told, sees_rules, "{told}");
            }
        }
        Ok(())
    }
}
